//! Isolated historical shape: epoch zero was settled, parent wake failed,
//! a later control receipt advanced only the delivery head.
use super::*;
use peer_store::matter::v11;
use rusqlite::{Connection, params};

pub(super) fn install(db: &Connection, scope: &str, matter: &str, session: &str, logical: &str) {
    let sender = format!("bot:{scope}:{logical}");
    let op = "old-admission";
    let id = format!(
        "workbench-{}",
        crate::sha256_json(&json!([scope, sender, op]))
    );
    let digest = v11::body_sha256_hex;
    db.execute("UPDATE worker_mailbox SET state='unknown' WHERE run_id=? AND kind='settled' AND state='leased'",[session]).unwrap();
    let (result,version,evidence,seq,generation):(String,i64,String,i64,i64)=db.query_row(
        "SELECT r.result_id,r.version,r.evidence_digest,b.seq,b.lease_generation FROM worker_mailbox b JOIN matter_results r USING(run_id)
         WHERE b.run_id=? AND b.kind='settled' AND b.state='unknown' AND r.finalization_status='running'",[session],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    let payload=json!({"input":"wake","surface":"autonomous_wake","sourceMailboxRunId":session,
        "sourceMailboxEpoch":0,"sourceMailboxSeq":seq,"sourceMatterId":matter,"sourceRunId":session,
        "sourceLeaseGeneration":generation,"sourceResultId":result,"sourceResultVersion":version,"sourceEvidenceDigest":evidence}).to_string();
    db.execute("INSERT INTO timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,
         seq,payload_json,payload_digest,state,next_due_at)
         VALUES('wake-mail','input','wake-attempt','input',?1,401,?2,?3,'acked',1)",
         params![logical,payload,digest(&payload)]).unwrap();
    db.execute("INSERT INTO turn_attempts(logical_conversation_id,attempt_id,model_turn_id,input_id,input_ref,idempotency_key,
        fingerprint,state,failure_stage,failure_cause_code,user_safe_message,created_at,updated_at)
        VALUES(?1,'wake-attempt','wake-turn','wake','wake-mail','wake-key','fingerprint','failed','acp_turn','ENGINE_ERROR','interrupted',1,2)",
        [logical]).unwrap();
    db.execute("INSERT INTO worker_delivery_heads VALUES(?1,'matter_run',?2,?3,?2,?2,1,'running','peer',1,NULL,0,2,NULL,2,1)",
        params![scope,session,matter]).unwrap();
    db.execute("INSERT INTO worker_scheduler_slots(scope,target_kind,target_id,slot_phase,state_revision,updated_at)
        VALUES(?1,'matter_run',?2,'streaming_or_tools',3,1)",params![scope,session]).unwrap();
    db.execute("INSERT INTO worker_deliveries(delivery_id,scope,target_kind,target_id,matter_id,run_id,seq,priority_rank,
        sender_kind,sender_ref,intent,body_text,body_sha256,attachments_json,delivery_status,delivery_mode,target_epoch,
        claim_owner,claim_lease_until,version,created_at,updated_at)
        VALUES(?1,?2,'matter_run',?3,?4,?3,1,0,'parent_bot',?5,'followup','old stalled request',?6,'[]','claimed','resumed_in_place',1,
        'supervisor:7',2,1,1,1)",params![id,scope,session,matter,sender,digest("old stalled request")]).unwrap();
    let receipt = json!({"operationId":op,"ok":true,"deliveryId":id,"targetId":session,"targetKind":"matter_run",
        "outcome":"resumed_in_place","targetEpoch":1,"queueSeq":1,"nativeSessionId":session,"queuedCount":0});
    db.execute("INSERT INTO control_operations VALUES(?1,?2,?3,'project.worker.send','fingerprint','committed',?4,?5,1)",
       params![scope,sender,op,session,receipt.to_string()]).unwrap();
}

pub(super) fn assert_retained(db: &Connection, session: &str, expected: &str) {
    let row=db.query_row("SELECT d.delivery_status,d.body_text,b.state,b.ack_at IS NULL AND d.acked_turn_id IS NULL,r.finalization_status
        FROM worker_deliveries d JOIN worker_mailbox b USING(run_id) JOIN matter_results r USING(run_id)
        WHERE b.run_id=? AND b.kind='settled' AND d.seq=1",[session],
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,bool>(3)?,r.get::<_,String>(4)?))).unwrap();
    assert_eq!(
        row,
        (
            expected.into(),
            "old stalled request".into(),
            "unknown".into(),
            true,
            "running".into()
        )
    );
}

pub(super) fn send_via_host(
    host: &crate::NativeProjectHost,
    home: &Path,
    workspace: &Path,
    logical: &str,
    req: &WorkerSendRequest,
) -> peer_contract::worker_delivery::WorkerSendResponse {
    let mut state = crate::provider::TurnExecutionState {
        workspace_id: req.workspace_id.clone(),
        workspace_path: workspace.to_path_buf(),
        conversation_id: logical.into(),
        holds_lease: true,
        ..Default::default()
    };
    let mut send = |operation: &str, text: &str| {
        crate::orchestration::services::execute(
            home,
            host.supervisor(),
            &mut state,
            peer_runtime::control_mcp::ControlTool::WorkerSend,
            &json!({"operation_id": operation, "run_id":req.target_id, "text":text, "expected_epoch":0}),
            Default::default(),
            "test",
        )
    };
    assert_eq!(req.text.chars().count(), 8_000);
    let sent = send(&req.operation_id, &req.text).unwrap();
    assert_eq!(sent["ok"], true, "{sent}");
    assert_eq!(sent["replayed"], false);
    assert!(send("oversize", &format!("{}!", req.text)).is_err());
    let replay = send(&req.operation_id, &req.text).unwrap();
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["deliveryId"], sent["deliveryId"]);
    serde_json::from_value(sent).unwrap()
}
