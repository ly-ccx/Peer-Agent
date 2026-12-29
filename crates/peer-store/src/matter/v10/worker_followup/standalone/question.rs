//! The local writer is never selected by an RPC request. Both sources
//! reach the same transaction, but only the desktop keeps a bound origin.
use super::*;
use crate::PeerEndpoint;
use peer_protocol::delivery_receipt::{
    FollowupDecision as Decision, FollowupImage, StandaloneOrigin,
};
mod desktop;
use v11::{
    DeliveryEngineKind::Peer, DeliveryHeadState::Running,
    DeliveryTargetKind::StandaloneWorker as Target,
};
const OWNER: &str = "owner:desktop";
const METHOD: &str = "standalone-followup";

pub struct StandaloneQuestion {
    pub workspace: String,
    pub session: String,
    pub operation: String,
    pub input: String,
    pub draft_revision: u64,
    pub text: String,
    pub attachments: Vec<FollowupImage>,
    pub plan_digest: String,
    pub writer: String,
}
impl StandaloneQuestion {
    fn fingerprint(&self, desktop: Option<&StandaloneOrigin>) -> Stored<String> {
        if [
            &self.workspace,
            &self.session,
            &self.operation,
            &self.input,
            &self.writer,
        ]
        .iter()
        .any(|s| {
            s.is_empty() || s.trim() != **s || s.len() > 512 || s.chars().any(char::is_control)
        }) || self.draft_revision == 0
            || self.text.len() > v11::MAX_DELIVERY_BODY_BYTES
            || !FollowupImage::valid_message(&self.text, &self.attachments)
        {
            return Err(E::Invalid);
        }
        let local = hash(
            serde_json::to_vec(&(
                METHOD,
                &self.workspace,
                &self.session,
                &self.operation,
                &self.input,
                self.draft_revision,
                &self.plan_digest,
                &self.writer,
                &self.text,
                &self.attachments,
            ))?
            .as_slice(),
        );
        match desktop {
            None => Ok(local),
            Some(origin) => {
                self.check_origin(origin)?;
                Ok(hash(&serde_json::to_vec(&(&local, origin))?))
            }
        }
    }
}
impl MatterQuery<Option<Decision>> {
    pub fn standalone_answer(session: String, operation: String) -> Self {
        Self::new(move |r| r.question(&session, &operation, None))
    }
    pub fn replay_standalone(q: &StandaloneQuestion) -> Stored<Self> {
        let fp = q.fingerprint(None)?;
        let session = q.session.clone();
        let op = q.operation.clone();
        Ok(Self::new(move |r| r.question(&session, &op, Some(&fp))))
    }
}
impl MatterRead<'_> {
    pub(in crate::matter::v10) fn check_standalone_parent(&self, session:&str, logical:&str) -> Stored<()> {
        if self.first_command(session)?.command["logical"] != logical {return Err(E::SessionOwned)}
        Ok(())
    }
    fn first_command(&self, session: &str) -> Stored<OpeningRecord> {
        let op:String=self.db.query_row("SELECT operation_id FROM control_operations WHERE scope=? AND principal=? AND subject_id=? AND state='committed'",params![self.scope,CLAIM,session],|r|r.get(0))?;
        let issued = self
            .opening_record(None, session, &op)?
            .ok_or(E::SessionOwned)?;
        if !issued.local || issued.decision.as_deref()!=Some("consumed") || self.standalone_phase(&op,CLAIM)?!=issued.command["source"]
            || !self.db.prepare("SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=(SELECT bot FROM caller) AND logical_conversation_id=?")?
                .exists(params![self.scope,string(&issued.command,"logical")?])?{return Err(E::SessionOwned)}
        Ok(issued)
    }
    pub(super) fn question(
        &self,
        session: &str,
        op: &str,
        expected: Option<&str>,
    ) -> Stored<Option<Decision>> {
        Ok(self
            .question_record(session, op, expected)?
            .map(|(decision, _)| decision))
    }
    fn question_record(
        &self,
        session: &str,
        op: &str,
        expected: Option<&str>,
    ) -> Stored<Option<(Decision, Option<StandaloneOrigin>)>> {
        let opening = self.first_command(session)?;
        let prior:Option<(String,String,String,String,String)>=self.db.query_row(
            "SELECT method,state,subject_id,fingerprint,receipt_json FROM control_operations WHERE scope=? AND principal=? AND operation_id=?",
            params![self.scope,OWNER,op],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
        let Some((method, state, target, fp, raw)) = prior else {
            if self.db.prepare("SELECT 1 FROM control_operations WHERE scope=?1 AND operation_id=?2 UNION ALL SELECT 1 FROM worker_deliveries WHERE delivery_id=?2 UNION ALL SELECT 1 FROM matter_idempotency WHERE scope=?1 AND operation_id=?2 UNION ALL SELECT 1 FROM input_admissions WHERE input_id=?2 AND logical_conversation_id=?3")?.exists(params![self.scope,op,string(&opening.command,"logical")?])?{return Err(E::OperationConflict)}
            return Ok(None);
        };
        if method != METHOD
            || state != "committed"
            || target != session
            || expected.is_some_and(|s| s != fp)
        {
            return Err(E::OperationConflict);
        }
        let p: Value = serde_json::from_str(&raw)?;
        let answer: Decision = serde_json::from_value(p["decision"].clone())?;
        if p["issued"] != hash(opening.command.to_string().as_bytes())
            || p["request"] != fp
            || p["evidence"]
                != hash(serde_json::to_vec(&(&p["source"], &p["issued"], &answer, &fp))?.as_slice())
            || !matches!(&answer,Decision::QueuedForNextTurn{delivery_id,version,..} if delivery_id==op && version=="1")
        {
            return Err(E::Invalid);
        }
        let origin = desktop::origin(&p["source"])?;
        if let Some(original) = &origin {
            let subject = &original.plan.subject;
            if !original.valid()
                || original.operation_id != op
                || !answer.valid_for(op)
                || subject.session_id != session
                || subject.workspace_id != self.scope
                || opening.command["bot"] != subject.registration_id
                || opening.command["logical"] != subject.logical_conversation_id
            {
                return Err(E::Invalid);
            }
        }
        Ok(Some((answer, origin)))
    }
}
impl MatterStore {
    pub fn admit_standalone_question<G>(
        &self,
        q: &StandaloneQuestion,
        plan: &Value,
        endpoint: &PeerEndpoint,
        decode: impl Fn(&FollowupImage) -> Stored<Vec<u8>>,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<Decision> {
        self.commit_question(q, None, plan, endpoint, decode, pin)
    }
    fn commit_question<G>(
        &self,
        q: &StandaloneQuestion,
        desktop: Option<&StandaloneOrigin>,
        plan: &Value,
        endpoint: &PeerEndpoint,
        decode: impl Fn(&FollowupImage) -> Stored<Vec<u8>>,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<Decision> {
        let fp = q.fingerprint(desktop)?;
        let m = member(plan)?;
        let o = &plan["delegationOrigin"];
        if q.workspace != m["scope"]
            || q.session != m["session"]
            || q.plan_digest != hash(plan.to_string().as_bytes())
            || o["phase"] != "running"
            || o["workerConversationId"] != endpoint.identity.conversation_id
        {
            return Err(E::SessionOwned);
        }
        super::super::admission::verify_images(&q.attachments, decode)?;
        let images = serde_json::to_string(&q.attachments)?;
        let home = self
            .path
            .parent()
            .and_then(std::path::Path::parent)
            .ok_or(E::Invalid)?;
        let scope = q.workspace.as_str();
        let sid = q.session.as_str();
        self.pinned_command(scope,||Ok((pin().ok_or(E::SessionOwned)?,endpoint.try_hold_opening(home).ok_or(E::SessionOwned)?)),|tx|{
            if let Some(answer)=tx.question(sid,&q.operation,Some(&fp))?{return Ok(answer)}
            let opening=tx.first_command(sid)?;
            let cmd=&opening.command;
            let claim=&cmd["source"];
            tx.standalone_started(claim)?;
            let now=chrono::Utc::now().timestamp_millis();
            if !same_member(claim,&m) || claim["writer"]!=q.writer || cmd["admission"]!=o["runtimeAdmission"]
                || cmd["native"]!=json!(endpoint.identity) || cmd["owner"]!=json!(endpoint.owner)
                || cmd["until"].as_i64().is_none_or(|t|t<=now){return Err(E::SessionOwned)}
            if let Some(head)=v11::get_delivery_head(tx.db,scope,Target,sid).map_err(|_|E::Unavailable)?{
                let slot=v11::read_scheduler_slot(tx.db,scope,Target,sid).map_err(|_|E::Unavailable)?;
                if head.state!=Running||head.pending_approval||head.engine_kind!=Peer||head.active_turn_id.as_ref()!=Some(&endpoint.identity.stream_id)
                    ||head.current_epoch!=0||head.matter_id.is_some()|| head.run_id.is_some() ||head.session_id.as_deref()!=Some(sid)
                    ||slot.active_turn_id!=head.active_turn_id||slot.slot_phase!=v11::ExecutionSlotPhase::StreamingOrTools||slot.drain_policy!=v11::QueueDrainPolicy::Auto{return Err(E::SessionOwned)}
            }else{
                if tx.db.prepare("SELECT 1 FROM worker_scheduler_slots WHERE scope=?1 AND target_kind='standalone_worker' AND target_id=?2 UNION ALL SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind='standalone_worker' AND target_id=?2")?.exists([scope,sid])?{return Err(E::SessionOwned)}
                v11::sync_delivery_head(tx.db,&v11::SyncHeadCmd{scope:scope.into(),target_kind:Target,target_id:sid.into(),matter_id:None,run_id:None,session_id:Some(sid.into()),state:Running,engine_kind:Peer,supports_mid_turn_steer:false,active_turn_id:Some(endpoint.identity.stream_id.clone()),pending_approval:false,superseded_by_run_id:None,now_ms:now}).map_err(|_|E::Unavailable)?;
            }
            let answer=tx.enqueue_member(&v11::EnqueueDeliveryCmd{
                delivery_id:q.operation.clone(),scope:scope.into(),target_kind:Target,target_id:sid.into(),matter_id:None,run_id:None,session_id:Some(sid.into()),
                sender_kind:v11::DeliverySenderKind::User,sender_ref:v11::FOLLOWUP_OWNER.into(),intent:v11::DeliveryIntent::Followup,body_text:q.text.clone(),
                attachments_json:images,engine_kind:Peer,supports_mid_turn_steer:false,ack_unknown_risk:false,interrupt_requested:false,write_mode:false,claim_owner:String::new(),claim_ttl_ms:0,now_ms:now
            })?;
            let mut source=json!({"operation":cmd["operation"],"plan":q.plan_digest,"input":q.input,"revision":q.draft_revision,"writer":q.writer});
            if let Some(origin) = desktop {
                source["desktop"] = serde_json::to_value(origin)?;
            }
            let issued=hash(cmd.to_string().as_bytes());
            let evidence=hash(serde_json::to_vec(&(&source,&issued,&answer,&fp))?.as_slice());
            let record=json!({"source":source,"issued":issued,"decision":answer,"request":fp,"evidence":evidence});
            if tx.db.execute("INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
                VALUES(?,?,?,?,?,'committed',?,?,?) ON CONFLICT DO NOTHING",params![scope,OWNER,q.operation,METHOD,fp,sid,record.to_string(),now])?!=1{return Err(E::OperationConflict)}
            Ok(answer)
        },|_|{})
    }
}

impl MatterQuery<v11::ProjectedSlotSnapshot> {
    pub fn scoped_standalone_queue(bot: String, sid: String) -> Self {
        Self::new(move |r| {
            let opening = r.first_command(&sid)?;
            if opening.command["bot"] != bot {
                return Err(E::SessionOwned);
            }
            let snap = v11::read_projected_slot_snapshot(r.db, r.scope, Target, &sid)
                .map_err(|_| E::Unavailable)?;
            let changes=crate::matter::v10::queue_control::History::read(r.db,r.scope,Target,&sid,&bot)?;
            for row in &snap.items {
                changes.version(row)?;
                r.checked_question(&sid, row)?;
                match row.delivery_status {
                    v11::DeliveryStatus::Queued if row.claim_owner.is_none() => {}
                    v11::DeliveryStatus::Claimed => {
                        let claim = r.standalone_phase(&row.delivery_id, NEXT)?;
                        r.check_front(&claim)?;
                    }
                    _ => return Err(E::Invalid),
                }
            }
            Ok(snap)
        })
    }
}

impl MatterRead<'_> {
    pub(super) fn checked_question(
        &self,
        sid: &str,
        row: &v11::WorkerDeliveryRow,
    ) -> Stored<Value> {
        let raw:String=self.db.query_row("SELECT receipt_json FROM control_operations WHERE scope=? AND principal=? AND operation_id=? AND method=?",params![self.scope,OWNER,row.delivery_id,METHOD],|x|x.get(0))?;
        let source = &serde_json::from_str::<Value>(&raw)?["source"];
        let q = StandaloneQuestion {
            workspace: self.scope.into(),
            session: sid.to_owned(),
            operation: row.delivery_id.clone(),
            input: string(source, "input")?.into(),
            draft_revision: source["revision"].as_u64().ok_or(E::Invalid)?,
            text: row.body_text.clone(),
            attachments: serde_json::from_str(&row.attachments_json)?,
            plan_digest: string(source, "plan")?.into(),
            writer: string(source, "writer")?.into(),
        };
        if row.scope != self.scope
            || row.target_kind != Target
            || row.target_id != sid
            || row.ack_unknown_risk
            || row.interrupt_requested
            || row.coalesced_into_id.is_some()
            || row.matter_id.is_some()
            || row.run_id.is_some()
            || row.sender_ref != v11::FOLLOWUP_OWNER
            || row.sender_kind != v11::DeliverySenderKind::User
            || row.intent != v11::DeliveryIntent::Followup
            || row.body_sha256 != v11::body_sha256_hex(&row.body_text)
            || !matches!(self.question(sid,&row.delivery_id,Some(&q.fingerprint(desktop::origin(source)?.as_ref())?))?,
                        Some(Decision::QueuedForNextTurn{seq,..}) if seq==row.seq.to_string())
        {
            return Err(E::Invalid);
        }
        Ok(source.clone())
    }
}
