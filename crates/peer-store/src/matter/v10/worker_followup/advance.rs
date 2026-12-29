//! Finishing a stopped Peer attempt and selecting its one successor. A
//! committed row is inspectable, but only the committing caller gets NextTurn.
use super::*;
use crate::matter::v10::{Error, Evidence, MatterActor, Operation, Result, Run, id, one};
use peer_protocol::ConversationExecution;
use rusqlite::{Connection, OptionalExtension};
use v11::{
    DeliveryEngineKind::Peer, DeliveryTargetKind::MatterRun, ExecutionSlotPhase as Phase,
    QueueDrainPolicy as Drain,
};

const CLAIM: &str = "worker-next";
const START: &str = "worker-next-start";

pub struct NextTurn(Value);
pub struct StartedTurn(Value);

pub(in crate::matter::v10) struct Advance {
    original: WorkerFollowup,
    stopped: ConversationExecution,
    used: u64,
    limit: u64,
    pub(super) selected: Option<NextTurn>,
    applied: bool,
}

impl MatterActor {
    #[allow(clippy::too_many_arguments)]
    pub fn finish_peer_turn<G>(
        &self,
        op: Operation,
        r: Run,
        evidence: Evidence,
        review: (&str, &Value),
        original: WorkerFollowup,
        budget: (u64, u64),
        hold: impl FnOnce() -> Option<G>,
    ) -> Result<Option<NextTurn>> {
        if evidence.outcome != "completed"
            || review.0 != "passed"
            || !original.matches_claim(r.run, evidence.lease_token)
        {
            return Err(Error::Invalid);
        }
        let home = self
            .db_path()
            .parent()
            .and_then(std::path::Path::parent)
            .ok_or(Error::Invalid)?;
        let stopped = crate::ConversationStore::new(home)
            .read_conversation_execution(
                original.plan["conversation"]
                    .as_str()
                    .ok_or(Error::Invalid)?,
            )
            .map_err(|_| Error::Unknown)?
            .filter(|x| {
                x.engine == "peer-native"
                    && x.permits_new_run()
                    && x.handles.is_empty()
                    && !x.unknown_usage
            })
            .ok_or(Error::Unknown)?;
        let mut advance = Advance {
            original,
            stopped,
            used: budget.0,
            limit: budget.1,
            selected: None,
            applied: false,
        };
        self.with_kernel(true, |k| {
            k.admit(advance.original.plan["bot"].as_str())
                .map_err(|_| Error::Fenced)?;
            let _held = hold().ok_or(Error::Fenced)?;
            k.settle_turn(op, r, evidence, Some(review), Some(&mut advance))?;
            // A replayed receipt, even on the same connection, is read-only.
            if !advance.applied {
                return Err(Error::Conflict);
            }
            Ok(advance.selected)
        })
    }
}

pub(super) fn record(
    db: &Connection,
    scope: &str,
    subject: &str,
    method: &str,
    operation: &str,
    value: &Value,
    now: i64,
) -> Result<()> {
    let raw = value.to_string();
    one(db.execute("INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
        VALUES(?1,?2,?3,?2,?4,'committed',?5,?6,?7) ON CONFLICT DO NOTHING",
        params![scope,method,operation,hash(raw.as_bytes()),subject,raw,now])?)
}

impl Advance {
    pub(in crate::matter::v10) fn apply(
        &mut self,
        db: &Connection,
        op: Operation,
        r: Run,
        digest: &str,
        report: &str,
        review: &Value,
    ) -> Result<Option<String>> {
        let f = op.fence;
        let now = chrono::Utc::now().timestamp_millis();
        let scope = f.workspace;
        let read = MatterRead {
            db,
            scope,
            version: 10,
        };
        let original = &self.original;
        let p = &original.plan;
        let cid = &self.stopped.identity.conversation_id;
        let turn = &self.stopped.identity.stream_id;
        if r.epoch != 0
            || r.run != original.session
            || r.matter != original.matter
            || p["runVersion"] != r.version
            || p["writer"] != f.owner
            || p["generation"] != f.generation
            || p["attempt"] != 1
            || !p["gate"].is_null()
            || !p["approval"].is_null()
            || p["approvalRequired"] == true
            || !matches!(p["phase"].as_str(), Some("running" | "verifying"))
            || read
                .worker_followup(r.matter, r.run, 0, Some((cid, &p["admission"])))
                .map_err(|_| Error::Fenced)?
                != *original
        {
            return Err(Error::Fenced);
        }
        let opening = read
            .opening(r.matter, p["operation"].as_str().ok_or(Error::Invalid)?)
            .map_err(|_| Error::Fenced)?
            .ok_or(Error::Conflict)?;
        let cmd = &opening.command;
        if !opening.local
            || opening.decision.as_deref() != Some("consumed")
            || cmd["native"] != json!(self.stopped.identity)
            || cmd["owner"] != json!(self.stopped.owner)
            || cmd["session"] != r.run
            || cmd["version"] != r.version
            || [
                "run",
                "plan",
                "attempt",
                "writer",
                "generation",
                "lease",
                "admission",
                "execution",
                "bot",
                "logical",
                "prepared",
            ]
            .iter()
            .any(|k| cmd[*k] != p[*k])
        {
            return Err(Error::Fenced);
        }
        self.applied = true;
        let Some(head) = original.head.as_ref() else {
            return Ok(None);
        };
        let epoch = head.current_epoch;
        let slot = &original.slot;
        let (version,path,sha):(i64,String,String)=db.query_row(
            "SELECT version,relative_path,sha256 FROM matter_artifacts WHERE matter_id=? AND run_id=? AND kind='report' ORDER BY version DESC LIMIT 1",
            [r.matter,r.run], |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
        if report != sha
            || version <= 0
            || (epoch > 0
                && p["turn"]["reportVersion"]
                    .as_i64()
                    .and_then(|v| v.checked_add(1))
                    != Some(version))
        {
            return Err(Error::Conflict);
        }
        if head.state!=v11::DeliveryHeadState::Running || head.pending_approval || head.engine_kind!=Peer
            || head.active_turn_id.as_ref()!=Some(turn) || slot.active_turn_id.as_ref()!=Some(turn)
            || slot.slot_phase!=Phase::StreamingOrTools || slot.drain_policy!=Drain::Auto
            || !db.prepare("SELECT 1 FROM worker_scheduler_slots WHERE scope=? AND target_kind='matter_run' AND target_id=? AND state_revision=?")?
                .exists(params![scope,r.run,slot.state_revision])?
            || epoch==0 && !original.last_admission_matches(&read)? {return Err(Error::Conflict)}
        if epoch > 0 {
            let history=crate::matter::v10::queue_control::History::at_boundary(db,scope,MatterRun,r.run,
                p["bot"].as_str().ok_or(Error::Invalid)?,epoch).map_err(|_|Error::Conflict)?;
            let claim = &p["turn"];
            if claim["epoch"]!=epoch
                || claim["head"].as_i64().and_then(|v|v.checked_add(1))!=Some(head.version)
                || !claim["revision"].as_i64().and_then(|v|v.checked_add(1))
                    .is_some_and(|base|history.covers(base,slot.state_revision,head.version,epoch,turn))
                || !db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=? AND run_id=? AND delivery_id=? AND target_epoch=? AND version=? AND delivery_status='delivered' AND acked_turn_id=?")?
                .exists(params![scope,r.run,claim["delivery"].as_str(),epoch,claim["claim"].as_i64().and_then(|n|n.checked_add(1)),turn])? {return Err(Error::Conflict)}
            v11::insert_worker_epoch_result(
                db,
                &v11::WorkerEpochResultRow {
                    result_id: id(),
                    scope: scope.into(),
                    matter_id: r.matter.into(),
                    run_id: r.run.into(),
                    session_id: r.run.into(),
                    target_epoch: epoch,
                    triggered_by: "queue_drain".into(),
                    source_delivery_ids_json: json!([claim["delivery"]]).to_string(),
                    evidence_digest: digest.into(),
                    execution_outcome: "completed".into(),
                    report_artifact_path: Some(path.clone()),
                    report_artifact_sha256: Some(sha.clone()),
                    delivery_mode: v11::DeliveryMode::QueuedForNextTurn,
                    parent_notified: false,
                    ended_at: now,
                },
            )?;
        }
        // This domain admits one user message at a time. Never skip an
        // unverified front member or enter the legacy coalescing path.
        let next:Option<String>=db.query_row("SELECT delivery_id FROM worker_deliveries WHERE scope=? AND target_kind='matter_run' AND target_id=? AND delivery_status='queued' ORDER BY priority_rank DESC,seq ASC LIMIT 1",
            [scope,r.run],|row|row.get(0)).optional()?;
        let Some(delivery) = next else {
            v11::set_slot_phase(
                db,
                scope,
                MatterRun,
                r.run,
                Phase::Idle,
                None,
                Some(false),
                Some(Drain::Auto),
                Some(None),
                None,
                Peer,
                false,
                now,
            )?;
            return Ok(None);
        };
        let member_version=v11::get_delivery_by_id(db,&delivery)?.ok_or(Error::Conflict)?.version;
        let member = read
            .checked_member(original, &delivery, member_version)
            .map_err(|_| Error::Conflict)?;
        if self.used == 0 || self.used >= self.limit || member.seq <= 0 || member.delivery_status!=v11::DeliveryStatus::Queued {
            return Err(Error::Conflict);
        }
        let operation = id();
        let generation = id();
        let attempt = id();
        let (lease,until):(i64,i64)=db.query_row("UPDATE matter_run_leases SET fencing_token=fencing_token+1,heartbeat_at_ms=?1,updated_at=?1
            WHERE run_id=?2 AND matter_id=?3 AND follow_up_epoch=0 AND fencing_token=?4 AND state='active' AND heartbeat_at_ms+ttl_ms>?1
            RETURNING fencing_token,heartbeat_at_ms+ttl_ms",params![now,r.run,r.matter,p["lease"].as_i64()],|row|Ok((row.get(0)?,row.get(1)?)))?;
        one(db.execute("UPDATE matter_runs SET version=version+1 WHERE scope=? AND run_id=? AND epoch=0 AND version=? AND state='running'",params![scope,r.run,r.version])?)?;
        let checkpoint:i64=db.query_row("UPDATE worker_checkpoints SET version=version+1,
            resume_json=json_set(json_remove(resume_json,'$.runtimeAdmission'),'$.executionGeneration',?1,'$.activeAttemptId',?2,'$.continueWorkerConversation',json('true')),
            progress_json=json_set(progress_json,'$.workerTurnsUsed',?3,'$.workerTurnLimit',?4,'$.phase','running'),updated_at=?5
            WHERE run_id=?6 AND version=?7 AND COALESCE(progress_json->>'workerTurnsUsed',0)<?3
            AND COALESCE(progress_json->>'workerTurnLimit',?4)>=?4 RETURNING version",
            params![generation,attempt,self.used,self.limit,now,r.run,p["version"].as_i64()],|row|row.get(0))?;
        one(db.execute("UPDATE worker_deliveries SET delivery_status='claimed',claim_owner=?,claim_lease_until=?,target_epoch=?,version=version+1,updated_at=?
            WHERE delivery_id=? AND delivery_status='queued' AND version=? AND claim_owner IS NULL",params![operation,until,epoch+1,now,delivery,member.version])?)?;
        one(db.execute("UPDATE worker_delivery_heads SET current_epoch=current_epoch+1 WHERE scope=? AND target_kind='matter_run' AND target_id=? AND version=? AND current_epoch=?",params![scope,r.run,head.version,epoch])?)?;
        one(db.execute("UPDATE worker_scheduler_slots SET active_turn_id=NULL WHERE scope=? AND target_kind='matter_run' AND target_id=? AND state_revision=?",params![scope,r.run,slot.state_revision])?)?;
        let prepared = v11::set_slot_phase(
            db,
            scope,
            MatterRun,
            r.run,
            Phase::Preparing,
            None,
            Some(false),
            Some(Drain::Auto),
            Some(None),
            None,
            Peer,
            false,
            now,
        )?;
        let claim = json!({"operation":operation,"scope":scope,"run":r.run,"matter":r.matter,"session":original.session,
            "bot":p["bot"],"plan":p["plan"],"writer":f.owner,"generation":f.generation,"prepare":p["prepare"].as_str().unwrap_or(p["operation"].as_str().ok_or(Error::Invalid)?),
            "prior":cmd["dispatch"],"native":self.stopped.identity,"priorLease":p["lease"],"priorAdmission":p["admission"],"priorVersion":p["version"],
            "reportVersion":version,"reportPath":path,"reportDigest":sha,"outcome":"completed","review":review,"evidence":digest,"delivery":delivery,"member":member.version,"claim":member.version+1,"epoch":epoch+1,
            "content":hash(serde_json::to_string(&(&member.body_text,&member.attachments_json))?.as_bytes()),
            "lease":lease,"until":until,"checkpoint":checkpoint,"execution":generation,"attempt":attempt,"runVersion":r.version+1,
            "revision":prepared.state_revision,"head":head.version+1,"used":self.used,"limit":self.limit});
        record(db, scope, r.matter, CLAIM, &operation, &claim, now)?;
        self.selected = Some(NextTurn(claim));
        Ok(Some(operation))
    }
}

impl MatterRead<'_> {
    // Read the original claim in the same snapshot as the tray. A read
    // neither needs a live execution lease nor returns a start capability.
    pub(super) fn check_projected_claim(
        &self,
        row: &v11::WorkerDeliveryRow,
        head: &v11::WorkerDeliveryHead,
        slot: &v11::WorkerSchedulerSlot,
        registration: &str,
    ) -> Stored<()> {
        let op = row.claim_owner.as_deref().ok_or(E::Invalid)?;
        let (raw, fp): (String, String) = self.db.query_row(
            "SELECT receipt_json,fingerprint FROM control_operations
             WHERE scope=?1 AND principal=?2 AND method=?2 AND subject_id=?3
               AND operation_id=?4 AND state='committed'",
            params![self.scope, CLAIM, row.matter_id, op],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let claim: Value = serde_json::from_str(&raw)?;
        if hash(raw.as_bytes()) != fp
            || claim["operation"] != op
            || claim["scope"] != self.scope
            || claim["bot"] != registration
            || claim["matter"].as_str() != row.matter_id.as_deref()
            || claim["run"] != row.target_id
            || claim["session"] != row.target_id
            || claim["delivery"] != row.delivery_id
            || claim["member"].as_i64().and_then(|v|v.checked_add(1))!=Some(row.version)
            || claim["claim"] != row.version
            || row.version < 2
            || row.seq <= 0
            || row.target_epoch != head.current_epoch
            || claim["epoch"] != head.current_epoch
            || claim["head"] != head.version
            || claim["revision"] != slot.state_revision
            || row.claim_lease_until.is_none()
            || claim["until"].as_i64() != row.claim_lease_until
            || claim["content"]
                != hash(serde_json::to_string(&(&row.body_text, &row.attachments_json))?.as_bytes())
            || head.state != v11::DeliveryHeadState::Running
            || head.engine_kind != Peer
            || slot.slot_phase != Phase::Preparing
            || slot.active_turn_id.is_some()
            || row.acked_turn_id.is_some()
        {
            return Err(E::Invalid);
        }
        Ok(())
    }

    pub(super) fn checked_member(
        &self,
        original: &WorkerFollowup,
        id: &str,
        version: i64,
    ) -> Stored<v11::WorkerDeliveryRow> {
        let row = v11::get_delivery_by_id(self.db, id)
            .map_err(|_| E::Invalid)?
            .ok_or(E::NotFound)?;
        let raw:String=self.db.query_row("SELECT receipt_json FROM control_operations WHERE scope=? AND operation_id=? AND principal='owner:desktop' AND method=?",
            params![self.scope,id,peer_protocol::delivery_receipt::MATTER_FOLLOWUP],|r|r.get(0))?;
        use peer_protocol::delivery_receipt::{FollowupDecision, FollowupReceipt, MatterFollowup};
        let answer: FollowupReceipt =
            serde_json::from_value(serde_json::from_str::<Value>(&raw)?["answer"].clone())?;
        let k = &answer.origin.key;
        let req = MatterFollowup {
            origin: answer.origin.clone(),
            text: row.body_text.clone(),
            attachments: serde_json::from_str(&row.attachments_json)?,
        };
        if !req.valid()
            || row.scope != self.scope
            || row.target_kind != MatterRun
            || row.target_id != original.session
            || row.version != version
            || row.sender_ref != v11::FOLLOWUP_OWNER
            || row.intent != v11::DeliveryIntent::Followup
            || row.sender_kind != v11::DeliverySenderKind::User
            || row.ack_unknown_risk
            || row.interrupt_requested
            || row.acked_turn_id.is_some()
            || row.body_sha256 != v11::body_sha256_hex(&row.body_text)
            || k.operation_id != id
            || k.matter_id != original.matter
            || k.registration_id != original.plan["bot"]
            || k.session_id != original.session
            || k.run_id != original.session
            || row.matter_id.as_ref() != Some(&k.matter_id)
            || row.run_id.as_ref() != Some(&k.run_id)
            || answer.origin.conversation_id != original.plan["conversation"]
            || answer.origin.plan_id != original.plan["plan"]
            || !matches!(&answer.decision, FollowupDecision::QueuedForNextTurn{seq,..} if *seq==row.seq.to_string())
            || self
                .followup_answer(k, Some(&super::admission::fingerprint(&req)?))?
                .as_ref()
                != Some(&answer)
        {
            return Err(E::Invalid);
        }
        Ok(row)
    }

    pub(super) fn turn(&self, session: &str, generation: &str, started: bool) -> Stored<Value> {
        let (raw,fp):(String,String)=self.db.query_row("SELECT o.receipt_json,o.fingerprint FROM control_operations o
            JOIN worker_delivery_heads h ON h.scope=o.scope AND h.target_id=?2 AND h.target_kind='matter_run'
            JOIN matters m ON m.scope=h.scope AND m.matter_id=h.matter_id AND m.active_run_id=h.target_id
            JOIN authorized_run_slots r ON r.scope=m.scope AND r.matter_id=m.matter_id AND r.run_id=m.active_run_id AND r.brief_revision=m.brief_revision
            JOIN worker_plan_heads ph USING(run_id) JOIN worker_checkpoints c USING(run_id,plan_id)
            JOIN matter_run_leases l ON l.run_id=r.run_id
            JOIN workspace_writer w ON w.workspace_id=m.scope
            WHERE o.scope=?1 AND o.principal=?3 AND o.method=?3 AND o.state='committed' AND o.subject_id=m.matter_id
            AND m.owner_bot_id=(SELECT bot FROM caller) AND m.owner_bot_id=o.receipt_json->>'bot'
            AND m.status NOT IN ('cancelled','delivered') AND r.state='running' AND r.session_id=?2 AND r.epoch=0
            AND h.state='running' AND h.pending_approval=0 AND h.superseded_by_run_id IS NULL
            AND h.current_epoch=o.receipt_json->>'epoch' AND r.version=o.receipt_json->>'runVersion'
            AND o.receipt_json->>'run'=?2 AND o.receipt_json->>'execution'=?4 AND c.resume_json->>'executionGeneration'=?4
            AND c.plan_id=o.receipt_json->>'plan' AND c.resume_json->>'activeAttemptId'=o.receipt_json->>'attempt'
            AND c.resume_json->>'workerConversationId'=o.receipt_json->>'$.native.conversationId'
            AND c.progress_json->>'cancellationRequestedAt' IS NULL AND c.progress_json->>'supersededBy' IS NULL
            AND c.progress_json->>'approvalId' IS NULL AND c.resume_json->>'planApprovalId' IS NULL
            AND w.owner=o.receipt_json->>'writer' AND w.generation=o.receipt_json->>'generation'
            AND w.mode='active' AND w.lease_until>?5 AND l.state='active' AND l.fencing_token=o.receipt_json->>'lease'
            AND l.heartbeat_at_ms+l.ttl_ms>?5 AND NOT EXISTS(SELECT 1 FROM worker_fences f WHERE f.scope=r.scope AND f.session_id=r.session_id AND (f.fenced OR f.disposition!='active'))
            AND EXISTS(SELECT 1 FROM control_operations t WHERE t.scope=?1 AND t.principal=?6 AND t.operation_id=o.operation_id
              AND t.subject_id=o.subject_id AND t.state='committed' AND t.receipt_json->>'claim'=o.fingerprint)=?7",
            params![self.scope,session,CLAIM,generation,chrono::Utc::now().timestamp_millis(),START,started],|r|Ok((r.get(0)?,r.get(1)?)))?;
        if hash(raw.as_bytes()) != fp {
            return Err(E::Invalid);
        }
        Ok(serde_json::from_str(&raw)?)
    }
}

impl NextTurn {
    pub fn consume<G>(
        &self,
        store: &crate::matter::MatterStore,
        key: &crate::matter::worktree_fences::WorkerKey,
        checkpoint: u64,
        previous: &ConversationExecution,
        hold: impl FnOnce() -> Option<G>,
    ) -> Stored<StartedTurn> {
        let c = &self.0;
        let scope = c["scope"].as_str().ok_or(E::Invalid)?;
        if c["attempt"] != key.attempt_id
            || c["execution"] != key.generation
            || c["run"] != key.run_id
            || key.follow_up_epoch != 0
            || key.session_id != key.run_id
            || c["checkpoint"] != checkpoint
            || c["native"] != json!(previous.identity)
            || !previous.permits_new_run()
            || previous.unknown_usage
        {
            return Err(E::SessionOwned);
        }
        store.pinned_command(scope,||hold().ok_or(E::SessionOwned),|tx|{
            let now=chrono::Utc::now().timestamp_millis();
            let op=c["operation"].as_str().ok_or(E::Invalid)?;
            if tx.turn(&key.session_id,&key.generation,false)?!=*c || c["until"].as_i64().is_none_or(|v|v<=now)
                || !tx.db.prepare("SELECT 1 FROM worker_scheduler_slots s JOIN worker_delivery_heads h USING(scope,target_kind,target_id)
                    JOIN worker_deliveries d USING(scope,target_kind,target_id) JOIN worker_checkpoints p ON p.run_id=h.run_id
                    WHERE s.scope=? AND s.target_kind='matter_run' AND s.target_id=? AND s.slot_phase='preparing' AND s.active_turn_id IS NULL
                    AND s.state_revision=? AND s.drain_policy='auto' AND h.version=? AND p.version=? AND p.resume_json->>'runtimeAdmission' IS NULL
                    AND d.delivery_id=? AND d.version=? AND d.delivery_status='claimed' AND d.claim_owner=? AND d.target_epoch=h.current_epoch")?
                    .exists(params![scope,key.run_id,c["revision"].as_i64(),c["head"].as_i64(),checkpoint,c["delivery"].as_str(),c["claim"].as_i64(),op])? {return Err(E::SessionOwned)}
            record(tx.db,scope,c["matter"].as_str().ok_or(E::Invalid)?,START,op,&json!({"claim":hash(c.to_string().as_bytes())}),now).map_err(|_|E::OperationConflict)
        }, |_|{})?;
        Ok(StartedTurn(c.clone()))
    }
}
impl StartedTurn {
    pub fn report_version(&self) -> i64 {
        self.0["reportVersion"].as_i64().expect("verified report")
    }
    pub fn lease(&self) -> i64 {
        self.0["lease"].as_i64().expect("committed lease")
    }
    pub fn matches(&self, key: &crate::matter::worktree_fences::WorkerKey, cid: &str) -> bool {
        self.0["attempt"] == key.attempt_id
            && self.0["execution"] == key.generation
            && self.0["run"] == key.run_id
            && self.0["native"]["conversationId"] == cid
    }
    pub fn previous(&self) -> &Value {
        &self.0["native"]
    }
}
