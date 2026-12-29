use super::*;
use crate::supervisor::checkpoint;
use peer_store::matter::{MATTER_DATABASE, MatterQuery};
use std::{cell::RefCell, rc::Rc};

#[tokio::test]
async fn successful_opening_does_not_imply_a_second_admission() {
    run_original(true, Stop::Finish).await;
}

#[tokio::test]
async fn incomplete_opening_reply_never_advances_the_followup() {
    run_original(true, Stop::Incomplete).await;
}

#[tokio::test]
async fn rotation_after_reply_closes_the_native_boundary() {
    run_original(true, Stop::RotateReply).await;
}

pub(super) fn after_reply(output: &Observe<'_>) {
    let supervisor = output.supervisor;
    let (req, _) = output.recorded.as_ref().unwrap();
    let key = &req.origin.key;
    let episode = supervisor.followup_episode(&key.session_id, 0).unwrap();
    let start = episode.launch().unwrap();
    let current = supervisor
        .conversations
        .read_conversation_execution(&req.origin.conversation_id)
        .unwrap()
        .unwrap();
    let first = opening(&supervisor.data_home, &key.workspace_id, &key.session_id);
    assert_eq!(first.command["native"], json!(current.identity));
    assert_eq!(first.command["owner"], json!(current.owner));
    assert_eq!(
        current.phase,
        peer_protocol::ConversationExecutionPhase::Active
    );
    assert!(start.try_hold_peer().is_some());
    assert!(
        start
            .observe_peer_receiver(&supervisor.conversations)
            .is_none()
    );
    eprintln!(
        "same active receiver after reply, execution revision={}, opening observation expired",
        current.revision
    );
    if output.stop == Stop::RotateReply {
        let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(&supervisor.data_home);
        let instance = first.command["admission"]["identity"]["runtimeInstanceId"]
            .as_str()
            .unwrap();
        catalog
            .begin_login(instance, catalog.list().unwrap().revision)
            .unwrap();
        eprintln!("registration rotated before end-of-turn observation");
    }
}

// Observe the existing native loop and teardown hooks without supplying
// either a lifecycle result or a replacement launch.
pub(super) fn observe(
    home: &std::path::Path,
    ws: &str,
    session: &str,
) -> (
    impl Drop + use<>,
    Rc<RefCell<Vec<peer_protocol::ConversationExecutionPhase>>>,
) {
    use peer_protocol::ConversationExecutionPhase::{Active, Stopped};
    let (home, ws, session) = (home.to_owned(), ws.to_owned(), session.to_owned());
    let phases = Rc::new(RefCell::new(Vec::new()));
    let seen = phases.clone();
    let hook = peer_runtime::conversation_host::execution_fixture::install(
        move |stage, cid, _, _| {
            let expected = match stage {
                "loop_finished" => Active,
                "cleanup" => Stopped,
                _ => return Ok(()),
            };
            // The observation ends at the first actual cleanup. Later rounds
            // have distinct identities, checked by claimed() and finished().
            if seen.borrow().last() == Some(&Stopped) {
                return Ok(());
            }
            let native = ConversationStore::new(&home)
                .read_conversation_execution(cid)
                .unwrap()
                .unwrap();
            let first = opening(&home, &ws, &session);
            assert_eq!(first.command["native"], json!(native.identity));
            assert_eq!(native.phase, expected);
            assert!(native.valid());
            if expected == Stopped {
                assert_eq!(native.stop.as_ref().unwrap().owner, native.owner);
                assert!(native.handles.is_empty());
                let busy = checkpoint::worker_store(&home)
                    .require(
                        &ws,
                        MatterQuery::scoped_matter_queue(
                            first.command["bot"].as_str().unwrap().into(),
                            session.clone(),
                        ),
                    )
                    .unwrap();
                assert_eq!(
                    busy.slot.active_turn_id.as_ref(),
                    Some(&native.identity.stream_id)
                );
                use peer_store::matter::v11::{
                    DeliveryHeadState, DeliveryStatus, ExecutionSlotPhase, QueueDrainPolicy,
                };
                let head = busy.head.as_ref().unwrap();
                assert_eq!(head.current_epoch, 0);
                assert_eq!(head.state, DeliveryHeadState::Running);
                assert_eq!(head.active_turn_id, busy.slot.active_turn_id);
                assert_eq!(busy.slot.slot_phase, ExecutionSlotPhase::StreamingOrTools);
                assert_eq!(busy.slot.drain_policy, QueueDrainPolicy::Auto);
                assert_eq!((head.version, busy.slot.state_revision), (2, 3));
                assert_eq!(busy.items.len(), 1);
                let queued = &busy.items[0];
                assert_eq!(queued.delivery_status, DeliveryStatus::Queued);
                assert_eq!(queued.version, 1);
                assert_eq!(queued.delivery_id, "followup-1");
                assert!(queued.claim_owner.is_none() && queued.acked_turn_id.is_none());
            }
            let db = rusqlite::Connection::open_with_flags(
                home.join(MATTER_DATABASE),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let sql = "SELECT r.state,
             (SELECT count(*) FROM authorized_run_slots a WHERE a.scope=r.scope AND a.session_id=r.session_id
              AND a.state IN ('reserved','waiting')),
             (SELECT count(*) FROM matter_results m WHERE m.run_id=r.run_id),
             (SELECT count(*) FROM worker_deliveries d WHERE d.run_id=r.run_id AND d.claim_owner IS NOT NULL)
             FROM authorized_run_slots r WHERE r.scope=? AND r.session_id=? AND r.run_id=?";
            let (state, successors, results, claims): (String, i64, i64, i64) = db
                .query_row(sql, [&ws, &session, &session], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .unwrap();
            eprintln!(
                "{stage} native={:?} run={state} reserved/waiting={successors} results={results} claims={claims}",
                native.phase
            );
            assert_eq!(state, "running");
            assert_eq!((successors, results, claims), (0, 0, 0));
            seen.borrow_mut().push(native.phase);
            Ok(())
        },
    );
    (hook, phases)
}

pub(super) fn check_exit(output: &Observe<'_>, requests: &[Value], status: &str) {
    let supervisor = output.supervisor;
    let (req, answer) = output.recorded.as_ref().unwrap();
    let key = &req.origin.key;
    let home = &supervisor.data_home;
    let first = opening(home, &key.workspace_id, &key.session_id);
    let cid = &req.origin.conversation_id;
    assert_eq!(first.command["native"]["conversationId"], *cid);
    assert_eq!(first.command["execution"], req.origin.execution_generation);
    assert!(first.local);
    assert_eq!(output.seen, 1);
    assert!(!output.cancel.is_cancelled());
    let db = rusqlite::Connection::open_with_flags(
        home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let sql = "SELECT r.state,m.execution_outcome,m.verification_status,r.epoch,
            (SELECT count(*) FROM dispatch_preparations p
             WHERE p.scope=r.scope AND p.session_id=r.session_id AND p.state='committed'),
            (SELECT count(*) FROM worker_epoch_results e WHERE e.run_id=r.run_id),
            l.state,b.state
         FROM matter_runs r JOIN matter_results m USING(run_id)
         JOIN matter_run_leases l USING(run_id)
         JOIN worker_mailbox b ON b.run_id=r.run_id AND b.epoch=r.epoch AND b.kind='settled'
         WHERE r.scope=? AND r.matter_id=? AND r.run_id=? AND r.session_id=?";
    let (state, execution, verification, epoch, registered, results, lease, mail) = db
        .query_row(
            sql,
            [
                &key.workspace_id,
                &key.matter_id,
                &key.run_id,
                &key.session_id,
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            },
        )
        .unwrap();
    eprintln!("original lease={lease} settlement mail={mail}");
    assert_eq!(lease, "released");
    assert_eq!(state, "settled");
    let current = supervisor.read_plan(&req.origin.plan_id).unwrap();
    assert!(supervisor.bound_worker_preflight(&current).is_err());
    let store = checkpoint::worker_store(home);
    let queue = || {
        store
            .require(
                &key.workspace_id,
                MatterQuery::scoped_matter_queue(key.registration_id.clone(), key.run_id.clone()),
            )
            .unwrap()
    };
    let before = queue();
    let head = before.head.as_ref().unwrap();
    let messages = || {
        supervisor
            .conversations
            .fold_committed(cid, Vec::new, |rows, row, _| {
                if row["role"] == "user" {
                    rows.push(row);
                }
                Ok(())
            })
            .unwrap()
            .0
    };
    let users = messages();
    eprintln!(
        "dispatch run={} session={} cid={cid} attempt={} native={} epoch={epoch} status={status} run={state} execution={execution:?} verification={verification:?} preparations={registered} epochResults={results}",
        key.run_id, key.session_id, req.origin.attempt_id, first.command["native"]["streamId"]
    );
    eprintln!(
        "operation={} current head={:?}/{} slot={:?}/{:?} revision={} turn={:?} userRecords={} requests={}",
        key.operation_id,
        head.state,
        head.current_epoch,
        before.slot.slot_phase,
        before.slot.drain_policy,
        before.slot.state_revision,
        before.slot.active_turn_id,
        users.len(),
        requests.len()
    );
    use peer_store::matter::v11::{DeliveryHeadState, ExecutionSlotPhase, QueueDrainPolicy};
    assert_eq!(head.current_epoch, 0);
    assert_eq!(head.active_turn_id, before.slot.active_turn_id);
    eprintln!(
        "head version={} pause={:?} images={}",
        head.version,
        before.slot.pause_reason,
        req.attachments.len()
    );
    {
        assert_eq!(status, "failed");
        assert_eq!(execution, "failed");
        assert_eq!(verification, "skipped");
        assert_eq!(head.state, DeliveryHeadState::Settled);
        assert_eq!(before.slot.slot_phase, ExecutionSlotPhase::Idle);
        assert_eq!(
            before.slot.drain_policy,
            QueueDrainPolicy::PausedAfterFailure
        );
        assert!(before.slot.active_turn_id.is_none());
        assert_eq!((head.version, before.slot.state_revision), (3, 4));
        let code = if output.stop == Stop::Incomplete {
            "model_stream_incomplete"
        } else {
            "worker_delivery_unconfirmed"
        };
        assert_eq!(before.slot.pause_reason.as_deref(), Some(code));
        let failure: String = db
            .query_row(
                "SELECT verification_json->>'failureReasonCode' FROM matter_results WHERE run_id=?",
                [&key.run_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(failure, code);
        use peer_contract::worker_delivery::{
            ExecutionSlotPhaseWire, QueueDrainPolicyWire, QueueListRequest,
            WorkerDeliveryTargetKind,
        };
        let listed = supervisor
            .list_worker_queue(
                &QueueListRequest {
                    workspace_id: key.workspace_id.clone(),
                    target_kind: WorkerDeliveryTargetKind::MatterRun,
                    target_id: key.run_id.clone(),
                },
                Some(&key.registration_id),
            )
            .unwrap();
        assert_eq!(listed.slot_phase, Some(ExecutionSlotPhaseWire::Idle));
        assert_eq!(
            listed.drain_policy,
            Some(QueueDrainPolicyWire::PausedAfterFailure)
        );
        assert_eq!(listed.drain_pause_reason, before.slot.pause_reason);
        assert_eq!(listed.state_revision, Some(4));
        assert!(listed.active_turn_id.is_none() && !listed.can_steer_live);
        assert_eq!(listed.items.len(), 1);
        let item = &listed.items[0];
        assert_eq!(item.queue_id, key.operation_id);
        assert_eq!(item.full_text, req.text);
        assert_eq!(item.version, 1);
        assert_eq!(item.attachments.len(), req.attachments.len());
        for (visible, source) in item.attachments.iter().zip(&req.attachments) {
            assert_eq!(visible.id, source.id);
            assert_eq!(visible.data_url.as_ref(), Some(&source.data_url));
        }
        eprintln!(
            "scoped list {:?} reason matches result {failure}, no active turn or steering",
            listed.state_revision
        );
    }
    assert_eq!((epoch, registered, results), (0, 1, 0));
    assert_eq!(before.items.len(), 1);
    let row = &before.items[0];
    assert_eq!(row.delivery_id, key.operation_id);
    assert_eq!(row.body_text, req.text);
    assert_eq!(
        serde_json::from_str::<Value>(&row.attachments_json).unwrap(),
        json!(req.attachments)
    );
    assert_eq!(row.seq, 1);
    assert_eq!(row.version, 1);
    assert!(row.claim_owner.is_none() && row.acked_turn_id.is_none());
    assert_eq!(
        row.delivery_status,
        peer_store::matter::v11::DeliveryStatus::Queued
    );
    assert_eq!(users.len(), 1);
    assert_eq!(users[0]["id"], first.command["message"]);
    let prompt = users[0]["content"].as_str().unwrap();
    assert!(prompt.contains("Turn budget: 8 turns."));
    assert!(prompt.contains("Verify native execution."));
    assert!(!prompt.contains(req.text.trim()));
    // A truncated provider stream exercises the native transport retry budget.
    // Every attempt must still contain only the initial input.
    let retries = if output.stop == Stop::Incomplete {
        peer_runtime::model::SAME_PROVIDER_RETRY_DELAYS_MS.len()
    } else {
        0
    };
    assert_eq!(requests.len(), 1 + retries);
    for request in requests {
        assert!(request.to_string().contains("Verify native execution."));
        assert!(!request.to_string().contains(req.text.trim()));
    }
    assert_eq!(
        supervisor.read_matter_followup(key).unwrap().as_ref(),
        Some(answer)
    );
    assert_eq!(queue(), before);
    assert_eq!(messages(), users);
    eprintln!(
        "initial user=1 followup user=0 followup at model=0; same receipt, queued v1 without claim or ack"
    );
}

#[tokio::test]
async fn one_claimed_followup_reaches_the_original_conversation() {
    run_original(true, Stop::Next).await;
}
#[tokio::test]
async fn ordered_followups_each_consume_a_distinct_turn() {
    run_original(true, Stop::Series).await;
}

pub(super) fn claimed(output: &Observe<'_>, cid: &str) {
    let supervisor = output.supervisor;
    let (req, answer) = output.recorded.as_ref().unwrap();
    let k = &req.origin.key;
    assert_eq!(cid, req.origin.conversation_id);
    let db = rusqlite::Connection::open_with_flags(
        supervisor.data_home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let plan = supervisor.read_plan(&output.plan).unwrap();
    let origin = &plan["delegationOrigin"];
    assert_eq!(origin["initialAttemptId"], req.origin.attempt_id);
    assert_ne!(origin["activeAttemptId"], req.origin.attempt_id);
    assert_ne!(
        origin["executionGeneration"],
        req.origin.execution_generation
    );
    assert!(supervisor.bound_worker_preflight(&plan).is_err());
    let execution = supervisor
        .conversations
        .read_conversation_execution(cid)
        .unwrap()
        .unwrap();
    let n = output.seen;
    let count:i64=db.query_row("SELECT count(*) FROM worker_deliveries d JOIN worker_delivery_heads h USING(scope,target_kind,target_id) JOIN matter_runs r ON r.run_id=d.run_id JOIN matter_run_leases l ON l.run_id=d.run_id
        WHERE d.run_id=?1 AND h.current_epoch=?2 AND d.target_epoch=?2 AND d.version=3 AND d.delivery_status='delivered' AND d.acked_turn_id=?3
         AND r.state='running' AND r.epoch=0 AND l.state='active' AND NOT EXISTS(SELECT 1 FROM worker_mailbox WHERE run_id=?1 AND kind='settled')
         AND NOT EXISTS(SELECT 1 FROM matter_results WHERE run_id=?1)",rusqlite::params![k.run_id,n,execution.identity.stream_id],|r|r.get(0)).unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        supervisor.read_matter_followup(k).unwrap().as_ref(),
        Some(answer)
    );
    eprintln!(
        "turn {n} conversation {cid} attempt={} execution={} stream={} same run, no final result or mail",
        origin["activeAttemptId"], origin["executionGeneration"], execution.identity.stream_id
    );
}

pub(super) fn finished(output: &Observe<'_>, requests: &[Value]) {
    let supervisor = output.supervisor;
    let (req, answer) = output.recorded.as_ref().unwrap();
    let k = &req.origin.key;
    let expected = if output.stop == Stop::Series { 5 } else { 2 };
    let rows = supervisor
        .conversations
        .fold_committed(&req.origin.conversation_id, Vec::new, |out, row, _| {
            if row["role"] == "user" {
                out.push(row)
            }
            Ok(())
        })
        .unwrap()
        .0;
    assert_eq!(output.seen, expected);
    assert_eq!(rows.len(), expected);
    assert_eq!(requests.len(), expected);
    assert_eq!(rows[1]["content"], req.text);
    let [a, b] = ordered_images();
    let inputs = [
        ("followup-1", req.text.as_str(), if output.desktop_input { vec![a.clone(), b.clone()] } else { vec![] }),
        ("pure-image", "", vec![a.clone()]),
        ("mixed", "  image with text\n ", vec![b.clone()]),
        ("ordered", "  A then B ", vec![a, b]),
    ];
    for i in 1..expected {
        let msg = requests[i]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .unwrap();
        let (id, text, attachments) = &inputs[i - 1];
        assert_eq!(rows[i]["content"], *text);
        if attachments.is_empty() {
            assert!(rows[i]["attachments"].is_null());
            assert_eq!(msg["content"], *text);
        } else {
            assert_eq!(rows[i]["attachments"], json!(attachments));
            let mut parts = Vec::new();
            if !text.is_empty() {
                parts.push(json!({"type":"text","text":text}));
            }
            for image in attachments {
                parts.push(json!({"type":"image_url","image_url":{"url":image.data_url}}));
            }
            assert_eq!(msg["content"], json!(parts));
        }
        let mut key = k.clone();
        key.operation_id = (*id).into();
        let receipt = supervisor.read_matter_followup(&key).unwrap().unwrap();
        assert!(
            matches!(receipt.decision,peer_contract::delivery_receipt::FollowupDecision::QueuedForNextTurn{version,seq,..} if version=="1" && seq==i.to_string())
        );
        eprintln!(
            "epoch {i} {id} v1 unchanged, local + latest model input exact: {} bytes {} images",
            text.len(),
            attachments.len()
        );
    }
    assert!(!requests[0].to_string().contains(req.text.trim()));
    assert!(requests[1].to_string().contains(req.text.trim()));
    let db = rusqlite::Connection::open_with_flags(
        supervisor.data_home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let count = |sql: &str| {
        db.query_row(sql, [&k.run_id], |r| r.get::<_, usize>(0))
            .unwrap()
    };
    assert_eq!(
        count(
            "SELECT count(*) FROM matter_results WHERE run_id=? AND execution_outcome='completed' AND verification_status='passed'"
        ),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM worker_mailbox WHERE run_id=? AND kind='settled'"),
        1
    );
    assert_eq!(
        count(
            "SELECT count(DISTINCT sha256) FROM matter_artifacts WHERE kind='report' AND run_id=?"
        ),
        if output.stop == Stop::Series {
            expected
        } else {
            1
        }
    );
    assert_eq!(
        count("SELECT count(*) FROM matter_artifacts WHERE kind='report' AND run_id=?"),
        expected
    );
    for col in [
        "attempt",
        "execution",
        "lease",
        "priorLease",
        "delivery",
        "prior",
    ] {
        assert_eq!(
            count(&format!(
                "SELECT count(DISTINCT c.receipt_json->>'{col}') FROM control_operations c JOIN control_operations s USING(scope,operation_id) WHERE c.principal='worker-next' AND c.receipt_json->>'run'=? AND s.principal='worker-next-start' AND c.receipt_json->>'lease'=(c.receipt_json->>'priorLease')+1"
            )),
            expected - 1
        );
    }
    assert_eq!(
        count("SELECT count(*) FROM worker_epoch_results WHERE run_id=?"),
        expected - 1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM worker_deliveries WHERE run_id=? AND version=3 AND delivery_status='delivered'"
        ),
        expected - 1
    );
    assert_eq!(
        count("SELECT count(*) FROM matter_run_leases WHERE run_id=? AND state='released'"),
        1
    );
    assert_eq!(
        supervisor.read_matter_followup(k).unwrap().as_ref(),
        Some(answer)
    );
    let current = checkpoint::worker_store(&supervisor.data_home)
        .require(
            &k.workspace_id,
            MatterQuery::scoped_matter_queue(k.registration_id.clone(), k.run_id.clone()),
        )
        .unwrap();
    let head = current.head.unwrap();
    assert_eq!(
        head.state,
        peer_store::matter::v11::DeliveryHeadState::Settled
    );
    assert_eq!(head.current_epoch, expected as i64 - 1);
    assert_eq!(
        current.slot.slot_phase,
        peer_store::matter::v11::ExecutionSlotPhase::Idle
    );
    assert!(
        head.active_turn_id.is_none()
            && current.slot.active_turn_id.is_none()
            && current.items.is_empty()
    );
    eprintln!(
        "same run {} users={} transport={} one final answer and mail",
        k.run_id,
        rows.len(),
        requests.len()
    );
}

#[tokio::test]
async fn lost_claim_cannot_restart_or_release_a_later_member() {
    CUT.set(Cut::LoseClaim);
    run_original(true, Stop::Series).await;
    CUT.set(Cut::None);
}
#[tokio::test]
async fn rotation_before_start_cannot_recover_a_claim() {
    CUT.set(Cut::RotateClaim);
    run_original(true, Stop::Next).await;
    CUT.set(Cut::None);
}
#[tokio::test]
async fn prior_attempt_and_repeated_preflight_are_refused() {
    CUT.set(Cut::RepeatStart);
    run_original(true, Stop::Next).await;
    CUT.set(Cut::None);
}
pub(super) fn interrupted(output: &Observe<'_>, requests: &[Value]) {
    let (req, answer) = output.recorded.as_ref().unwrap();
    let db = rusqlite::Connection::open_with_flags(
        output.supervisor.data_home.join(MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let k = &req.origin.key;
    let count = |sql: &str| {
        db.query_row(sql, [&k.run_id], |r| r.get::<_, usize>(0))
            .unwrap()
    };
    assert_eq!(
        count("SELECT count(*) FROM matter_results WHERE run_id=?"),
        0
    );
    assert_eq!(
        count("SELECT count(*) FROM worker_mailbox WHERE run_id=? AND kind='settled'"),
        0
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM worker_deliveries WHERE run_id=? AND version=2 AND delivery_status='claimed' AND delivery_id='followup-1' AND acked_turn_id IS NULL"
        ),
        1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM worker_deliveries WHERE run_id=? AND version=1 AND delivery_status='queued'"
        ),
        if output.stop == Stop::Series { 3 } else { 0 }
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM control_operations s JOIN control_operations c USING(scope,operation_id) WHERE c.principal='worker-next' AND c.receipt_json->>'run'=? AND s.principal='worker-next-start'"
        ),
        0
    );
    assert_eq!(
        output.supervisor.read_matter_followup(k).unwrap().as_ref(),
        Some(answer)
    );
    assert_eq!(output.seen, 1);
    assert_eq!(requests.len(), 1);
    let users = output
        .supervisor
        .conversations
        .fold_committed(
            &req.origin.conversation_id,
            || 0,
            |n, row, _| {
                if row["role"] == "user" {
                    *n += 1
                }
                Ok(())
            },
        )
        .unwrap()
        .0;
    assert_eq!(users, 1);
    eprintln!(
        "claim interrupted {:?} users={users} requests=1 no start, no final or mail",
        CUT.get()
    );
}
