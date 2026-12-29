//! Supervisor boundary only. The sending side is a local owner with its
//! real episode lock. No RPC connection, bundle or signature is simulated.
use super::*;
use peer_contract::delivery_receipt::*;
use peer_protocol::delivery_receipt::{followup_digest, standalone_request};

fn editor() -> FollowupSender {
    FollowupSender::Desktop {
        client: "1".into(),
        connection: "2".into(),
        generation: "3".into(),
        attachment: "1".into(),
        access_revision: "1".into(),
        incarnation: "0".into(),
    }
}

pub(super) fn bind_matter(s: &SessionSupervisor, mut req: MatterFollowup) -> MatterFollowup {
    let k = &req.origin.key;
    let mut subject = FollowupSubject {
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
    let plan = s.observe_followup_plan(&subject).unwrap();
    subject.registration_id.push('x');
    assert!(s.observe_followup_plan(&subject).is_err());
    assert_eq!(plan.plan_id, req.origin.plan_id);
    assert_eq!(plan.conversation_id, req.origin.conversation_id);
    assert_eq!(plan.attempt_id, req.origin.attempt_id);
    assert_eq!(plan.execution_generation, req.origin.execution_generation);
    assert_eq!(
        plan.version,
        FollowupVersion::MatterRun {
            matter_revision: req.origin.matter_revision.clone(),
            brief_revision: req.origin.brief_revision.clone(),
            checkpoint_version: req.origin.checkpoint_version.clone(),
        }
    );
    req.origin.sender = editor();
    assert!(s.submit_matter_followup(&req).is_err());
    assert!(s.submit_bound_matter_followup(&req, || None::<()>).is_err());
    assert!(s.read_matter_followup(k).unwrap().is_none());
    assert_eq!(
        peer_protocol::delivery_receipt::followup_request(&json!(req)).as_ref(),
        Some(&req)
    );
    req
}

pub(super) fn standalone(s: &SessionSupervisor, plan: &Value, actions: bool) {
    let o = &plan["delegationOrigin"];
    let original = FollowupSubject {
        workspace_id: o["workspaceId"].as_str().unwrap().into(),
        registration_id: o["workerRuntimeSelection"]["origin"]["bot"]
            .as_str()
            .unwrap()
            .into(),
        logical_conversation_id: o["parentConversationId"].as_str().unwrap().into(),
        session_id: o["sessionId"].as_str().unwrap().into(),
        epoch: "0".into(),
        target: FollowupTarget::StandaloneWorker,
    };
    let mut wrong = original.clone();
    wrong.logical_conversation_id.push('x');
    assert!(s.observe_followup_plan(&wrong).is_err());
    let plan = s.observe_followup_plan(&original).unwrap();
    let text = "  original question  \n".to_owned();
    let attachments = ordered_images().to_vec();
    let req = StandaloneFollowup {
        origin: StandaloneOrigin {
            plan,
            operation_id: "solo-B".into(),
            input_instance: "solo-editor".into(),
            draft_revision: "2".into(),
            sender: editor(),
            content_sha256: followup_digest(&text, &attachments),
        },
        text,
        attachments,
    };
    assert_eq!(standalone_request(&json!(req)).as_ref(), Some(&req));
    let pin = || s.worker_episodes.try_lock().ok();
    let key = req.origin.key();
    let read = || s.read_bound_standalone_followup(&key).unwrap();
    let mut stale = req.clone();
    stale.origin.plan.attempt_id.push('x');
    assert!(s.submit_bound_standalone_followup(&stale, pin).is_err());
    assert!(
        s.submit_bound_standalone_followup(&req, || None::<()>)
            .is_err()
    );
    assert_eq!(read(), None);
    drop(s.submit_bound_standalone_followup(&req, pin).unwrap());
    let answer = read().unwrap();
    assert!(answer.matches(&key));
    assert_eq!(answer.origin, req.origin);
    assert_eq!(
        s.submit_bound_standalone_followup(&req, pin).unwrap(),
        answer
    );
    let mut bad_key = key.clone();
    bad_key.subject = wrong;
    assert!(s.read_bound_standalone_followup(&bad_key).is_err());
    let mut changed = req.clone();
    changed.attachments.reverse();
    changed.origin.content_sha256 = followup_digest(&changed.text, &changed.attachments);
    assert!(s.submit_bound_standalone_followup(&changed, pin).is_err());
    assert_eq!(read(), Some(answer));
    if actions {
        controls::enqueue(s, &original, |op, text, images| {
            let mut next = req.clone();
            next.origin.operation_id = op.into();
            next.origin.draft_revision = op.len().to_string();
            next.text = text.into();
            next.attachments = images;
            next.origin.content_sha256 = followup_digest(&next.text, &next.attachments);
            s.submit_bound_standalone_followup(&next, pin).unwrap();
        });
    }
}

mod controls;
pub(super) use controls::{check_actions, matter_actions};

#[tokio::test]
async fn matter_plan_matches_the_live_turn_and_reaches_the_original_receiver() {
    run_input(true, Stop::Next, None, true).await;
}

#[tokio::test]
async fn standalone_lost_answer_preserves_the_bound_images_and_one_successor() {
    CUT.set(Cut::Repeat);
    run_input(false, Stop::SoloFinish, None, true).await;
    CUT.set(Cut::None);
}
