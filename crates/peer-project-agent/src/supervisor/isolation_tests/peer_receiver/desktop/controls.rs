use super::*;
use peer_contract::worker_delivery::{QueueListRequest, WorkerDeliveryTargetKind as Kind};
use peer_protocol::delivery_receipt::tray_digest;

const TOP: &str = "  先处理这条 \n ";

pub(in super::super) fn matter_actions(s: &SessionSupervisor, req: &MatterFollowup) {
    let k = &req.origin.key;
    let subject = FollowupSubject {
        workspace_id: k.workspace_id.clone(),
        registration_id: k.registration_id.clone(),
        logical_conversation_id: k.logical_conversation_id.clone(),
        session_id: k.session_id.clone(),
        epoch: k.epoch.clone(),
        target: FollowupTarget::MatterRun {
            matter_id: k.matter_id.clone(),
            run_id: k.run_id.clone(),
        },
    };
    enqueue(s, &subject, |op, text, images| {
        let mut next = req.clone();
        next.origin.key.operation_id = op.into();
        next.origin.draft_revision = op.len().to_string();
        next.text = text.into();
        next.attachments = images;
        next.origin.content_sha256 = followup_digest(&next.text, &next.attachments);
        // A previous enqueue advances the matter revision. A new press
        // needs the live plan, never a relabelled stale first observation.
        let live = s.observe_followup_plan(&subject).unwrap();
        let FollowupVersion::MatterRun {
            matter_revision,
            brief_revision,
            checkpoint_version,
        } = live.version
        else {
            panic!("wrong target")
        };
        if next.origin.matter_revision != matter_revision {
            assert!(
                s.submit_bound_matter_followup(&next, || s.worker_episodes.try_lock().ok())
                    .is_err()
            );
            assert!(s.read_matter_followup(&next.origin.key).unwrap().is_none());
        }
        next.origin.matter_revision = matter_revision;
        assert_eq!(next.origin.brief_revision, brief_revision);
        assert_eq!(next.origin.checkpoint_version, checkpoint_version);
        s.submit_bound_matter_followup(&next, || s.worker_episodes.try_lock().ok())
            .unwrap();
    });
}

pub(super) fn enqueue(
    s: &SessionSupervisor,
    subject: &FollowupSubject,
    mut submit: impl FnMut(&str, &str, Vec<FollowupImage>),
) {
    let [a, b] = ordered_images();
    submit("discard", "", vec![a.clone()]);
    submit("move", TOP, vec![b.clone(), a.clone()]);
    submit("take-back", "  editing ", vec![a, b]);
    let kind = match subject.target {
        FollowupTarget::MatterRun { .. } => Kind::MatterRun,
        _ => Kind::StandaloneWorker,
    };
    let list = || {
        s.list_worker_queue(
            &QueueListRequest {
                workspace_id: subject.workspace_id.clone(),
                target_id: subject.session_id.clone(),
                target_kind: kind,
            },
            Some(&subject.registration_id),
        )
        .unwrap()
    };
    assert_eq!(list().items.len(), 4);
    let press = |id: &str, action: TrayAction, op: &str| {
        let state = list();
        let row = state.items.iter().find(|r| r.queue_id == id).unwrap();
        TrayChange {
            key: TrayKey {
                workspace_id: subject.workspace_id.clone(),
                registration_id: subject.registration_id.clone(),
                logical_conversation_id: subject.logical_conversation_id.clone(),
                target_kind: kind,
                target_id: subject.session_id.clone(),
                operation_id: op.into(),
                action,
            },
            sender: editor(),
            epoch: state.current_epoch,
            state_revision: state.state_revision.unwrap(),
            active_turn_id: state.active_turn_id,
            drain_policy: state.drain_policy.unwrap(),
            pause_reason: state.drain_pause_reason,
            queue_id: row.queue_id.clone(),
            version: row.version,
            seq: row.seq,
            priority_rank: row.priority_rank,
            content_sha256: tray_digest(&row.full_text, &row.attachments),
            editor: (action == TrayAction::WithdrawToEdit).then(|| TrayEditor {
                instance: "draft".into(),
                revision: 1,
            }),
        }
    };
    let apply = |req: &TrayChange| {
        s.submit_tray_change(req, "worker", || s.worker_episodes.try_lock().ok())
    };
    let stale = press("discard", TrayAction::Cancel, "late");
    let mut wrong_epoch = press("discard", TrayAction::Cancel, "other-epoch");
    wrong_epoch.epoch += 1;
    assert!(apply(&wrong_epoch).is_err());
    assert!(s.read_tray_change(&wrong_epoch.key).unwrap().is_none());
    assert_eq!(list().items.len(), 4);
    for (id, action, op, remaining) in [
        ("move", TrayAction::SendNow, "rank", 4),
        ("discard", TrayAction::Cancel, "delete", 3),
        ("take-back", TrayAction::WithdrawToEdit, "retrieve", 2),
    ] {
        let req = press(id, action, op);
        let (reply, claim) = apply(&req).unwrap();
        assert!(claim.is_none() && reply.matches(&req.key));
        assert_eq!(reply.remaining, remaining);
        assert_eq!(s.read_tray_change(&req.key).unwrap(), Some(reply.clone()));
        assert_eq!(apply(&req).unwrap(), (reply, None));
        assert!(apply(&stale).is_err());
        let snap = list();
        assert_eq!(snap.items.len(), remaining as usize);
        assert_eq!(snap.items[0].queue_id, "move");
        assert!(snap.items[0].priority_rank >= 1000);
        assert_eq!(snap.items[0].version, 2);
        eprintln!(
            "{kind:?} {action:?} {id} remaining={remaining}, duplicate observation unchanged"
        );
    }
}

pub(in super::super) fn check_actions(
    out: &Observe<'_>,
    requests: &[Value],
    sid: &str,
    ws: &str,
    matter: bool,
) {
    assert_eq!(out.seen, 3);
    assert_eq!(requests.len(), 3);
    let plan = out.supervisor.read_plan(&out.plan).unwrap();
    let cid = plan["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let rows = out
        .supervisor
        .conversations
        .fold_committed(cid, Vec::new, |out, row, _| {
            if row["role"] == "user" {
                out.push(row)
            }
            Ok(())
        })
        .unwrap()
        .0;
    assert_eq!(rows.len(), 3);
    let [a, b] = ordered_images();
    let last = if matter {
        "  next question  \n"
    } else {
        "  original question  \n"
    };
    for (i, text, images) in [(1, TOP, [&b, &a]), (2, last, [&a, &b])] {
        assert_eq!(rows[i]["content"], text);
        assert_eq!(rows[i]["attachments"], json!(images));
        let actual = requests[i]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .unwrap();
        assert_eq!(
            actual["content"],
            json!([{"type":"text","text":text},
            {"type":"image_url","image_url":{"url":images[0].data_url}},
            {"type":"image_url","image_url":{"url":images[1].data_url}}])
        );
    }
    let db = rusqlite::Connection::open_with_flags(
        out.supervisor
            .data_home
            .join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    for (id, status, version, epoch) in [
        ("move", "delivered", 4, 1),
        ("discard", "cancelled", 2, 0),
        ("take-back", "cancelled", 2, 0),
        (
            if matter { "followup-1" } else { "solo-B" },
            "delivered",
            3,
            2,
        ),
    ] {
        assert!(
            db.prepare(
                "SELECT 1 FROM worker_deliveries WHERE scope=? AND target_id=? AND delivery_id=?
            AND delivery_status=? AND version=? AND target_epoch=? AND claim_owner IS NULL"
            )
            .unwrap()
            .exists(rusqlite::params![ws, sid, id, status, version, epoch])
            .unwrap()
        );
    }
    eprintln!("3 native starts on one conversation, row 3 then 1 exact, 2 and 4 never sent");
}

#[tokio::test]
async fn task_tray_changes_reach_the_original_receiver_in_selected_order() {
    run_case(true, Stop::Next, None, true, true).await;
}

#[tokio::test]
async fn standalone_tray_changes_reach_the_original_receiver_in_selected_order() {
    CUT.set(Cut::Repeat);
    run_case(false, Stop::SoloFinish, None, true, true).await;
    CUT.set(Cut::None);
}
