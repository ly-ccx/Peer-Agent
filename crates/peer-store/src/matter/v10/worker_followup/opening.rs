//! First, single-member Peer command of an isolated, initially activated run.
//! All three facts point to worker-prepare. None can restore a live dispatch.
use super::*;
use crate::ConversationExecutionToken;
use crate::matter::MatterStore;
use peer_protocol::runtime_harness::{DelegatedCriterionFact, DelegatedTaskContract};
use rusqlite::OptionalExtension;

const ISSUE: &str = "worker-opening";
const DECISION: &str = "worker-opening-use";
const LOCAL: &str = "worker-opening-local";

/// Keep the task content opaque even during native Host initialization.
/// Only the checked transfer can fill the empty Host contract and message.
pub struct OpeningBody {
    prompt: String,
    goal: String,
    criteria: Vec<DelegatedCriterionFact>,
    binding: String,
    member: Option<(String, Value)>,
}

impl OpeningBody {
    pub fn freeze(prompt: String, contract: &mut DelegatedTaskContract) -> Stored<Self> {
        if !contract.read_only
            || contract.follow_up_prompt.is_some()
            || contract.follow_up_epoch != 0
            || peer_protocol::javascript_trim(&prompt).is_empty()
            || prompt.len() > 1024 * 1024
        {
            return Err(E::Invalid);
        }
        let goal = std::mem::take(&mut contract.goal);
        let criteria = std::mem::take(&mut contract.success_criteria);
        let binding = hash(&serde_json::to_vec(contract)?);
        Ok(Self {
            prompt,
            goal,
            criteria,
            binding,
            member: None,
        })
    }

    pub fn claimed(
        self,
        original: &WorkerFollowup,
        store: &MatterStore,
        workspace: &str,
    ) -> Stored<Self> {
        self.from_queue(&original.plan["turn"], store, workspace)
    }
    pub fn for_standalone(
        self,
        start: &StandaloneStart,
        store: &MatterStore,
        workspace: &str,
    ) -> Stored<Self> {
        if start.previous().is_some() {
            self.from_queue(&start.0, store, workspace)
        } else {
            Ok(self)
        }
    }
    fn from_queue(mut self, claim: &Value, store: &MatterStore, workspace: &str) -> Stored<Self> {
        let id = claim["delivery"].as_str().ok_or(E::Invalid)?.to_owned();
        let row = store.require(
            workspace,
            MatterQuery::new(move |read| {
                v11::get_delivery_by_id(read.db, &id)
                    .map_err(|_| E::Unavailable)?
                    .ok_or(E::NotFound)
            }),
        )?;
        if row.claim_owner.as_deref() != claim["operation"].as_str()
            || claim.get("claimVersion").unwrap_or(&claim["claim"]).as_i64() != Some(row.version)
            || row.version < 2
            || row.delivery_status != v11::DeliveryStatus::Claimed
            || claim.get("questionDigest").unwrap_or(&claim["content"])
                != &hash(
                    serde_json::to_string(&(&row.body_text, &row.attachments_json))?.as_bytes(),
                )
        {
            return Err(E::Invalid);
        }
        self.prompt = row.body_text;
        self.member = Some((
            row.delivery_id,
            serde_json::from_str(&row.attachments_json)?,
        ));
        Ok(self)
    }
    fn digest(&self) -> Stored<String> {
        if let Some(member) = &self.member {
            return Ok(hash(&serde_json::to_vec(&(
                &self.binding,
                &self.goal,
                &self.criteria,
                member,
            ))?));
        }
        Ok(hash(&serde_json::to_vec(&(
            &self.binding,
            &self.goal,
            &self.criteria,
        ))?))
    }
}

/// Deliberately neither cloneable nor deserializable. A read returns facts only.
enum Source {
    Matter(WorkerFollowup),
    Standalone(StandaloneStart),
}
impl Source {
    fn session(&self) -> &str {
        match self {
            Self::Matter(m) => &m.session,
            Self::Standalone(s) => s.0["session"].as_str().expect("verified session"),
        }
    }
    fn matter(&self) -> Option<&str> {
        match self {
            Self::Matter(m) => Some(&m.matter),
            Self::Standalone(_) => None,
        }
    }
    fn operation(&self) -> Stored<&str> {
        (match self {
            Self::Matter(m) => &m.plan,
            Self::Standalone(s) => &s.0,
        })["operation"]
            .as_str()
            .ok_or(E::Invalid)
    }
    fn live(&self, tx: &MatterWrite<'_>) -> Stored<Value> {
        match self {
            Self::Matter(m) => tx.opening_source(m),
            Self::Standalone(s) => {
                tx.standalone_started(&s.0)?;
                Ok(s.0.clone())
            }
        }
    }
    fn read(&self, tx: &MatterRead<'_>) -> Stored<Option<OpeningRecord>> {
        match self {
            Self::Matter(m) => tx.opening(&m.matter, self.operation()?),
            Self::Standalone(_) => tx.opening_record(None, self.session(), self.operation()?),
        }
    }
}
pub struct OpeningIssue {
    original: Source,
    record: Value,
}
pub struct OpeningUse(OpeningIssue);
pub struct OpeningTransfer(OpeningIssue);

#[derive(Debug, PartialEq)]
pub struct OpeningRecord {
    pub command: Value,
    pub decision: Option<String>,
    pub local: bool,
}

impl MatterQuery<Option<OpeningRecord>> {
    pub fn worker_opening(matter: &str, operation: &str) -> Self {
        let (matter, operation) = (matter.to_owned(), operation.to_owned());
        Self::new(move |r| r.opening(&matter, &operation))
    }
}

impl MatterRead<'_> {
    pub(super) fn opening(&self, matter: &str, op: &str) -> Stored<Option<OpeningRecord>> {
        // Do not reinterpret the answer using the latest run/queue. Check current
        // read rights and the original, immutable preparation instead.
        let prepare:Option<String>=self.db.query_row("SELECT receipt_json->>'prepare' FROM control_operations WHERE scope=? AND subject_id=? AND principal='worker-next' AND operation_id=? AND state='committed'",params![self.scope,matter,op],|r|r.get(0)).optional()?;
        let run: String = self.db.query_row(
            "SELECT p.run_id FROM dispatch_preparations p JOIN matters m USING(scope,matter_id)
             JOIN control_operations o ON o.scope=p.scope AND o.principal=p.principal AND o.operation_id=p.operation_id
             JOIN matter_idempotency i ON i.scope=p.scope AND i.matter_id=p.matter_id AND i.operation_id=p.operation_id
             WHERE p.scope=? AND p.matter_id=? AND p.operation_id=? AND p.principal='worker-prepare'
             AND i.receipt_json->>'runId'=p.session_id AND i.receipt_json->>'matterId'=p.matter_id
             AND m.owner_bot_id=(SELECT bot FROM caller) AND o.method='prepare_worker'
             AND o.state='committed' AND o.subject_id=p.matter_id AND o.receipt_json->>'runId'=p.run_id",
            params![self.scope,matter,prepare.as_deref().unwrap_or(op)],|r|r.get(0))?;
        self.opening_record(Some(matter), &run, op)
    }
    pub(super) fn opening_record(
        &self,
        matter: Option<&str>,
        session: &str,
        op: &str,
    ) -> Stored<Option<OpeningRecord>> {
        let phase = |key: &str| -> Stored<Option<Value>> {
            let row:Option<(String,String,String,String,String)>=self.db.query_row(
                "SELECT subject_id,method,state,fingerprint,receipt_json FROM control_operations
                 WHERE scope=? AND principal=? AND operation_id=?",params![self.scope,key,op],
                |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
            let Some((subject, method, state, fp, raw)) = row else {
                return Ok(None);
            };
            if subject != matter.unwrap_or(session)
                || method != key
                || state != "committed"
                || fp != hash(raw.as_bytes())
            {
                return Err(E::Invalid);
            }
            Ok(Some(serde_json::from_str(&raw).map_err(|_| E::Invalid)?))
        };
        let (issued, decision, local) = (phase(ISSUE)?, phase(DECISION)?, phase(LOCAL)?);
        let Some(command) = issued else {
            if decision.is_some() || local.is_some() {
                return Err(E::Invalid);
            }
            return Ok(None);
        };
        if command["scope"] != self.scope
            || command["operation"] != op
            || command["matter"] != json!(matter)
            || command["run"] != json!(matter.map(|_| session))
            || command["session"] != session
            || command["dispatch"] != json!([self.scope, ISSUE, op])
            || !self
                .db
                .prepare("SELECT 1 FROM caller WHERE bot=?")?
                .exists([command["bot"].as_str().ok_or(E::Invalid)?])?
        {
            return Err(E::Invalid);
        }
        let matches = |phase: &Value, kind: &str| phase == &evidence(&command, kind);
        let decision = match decision {
            Some(v) if matches(&v, "consumed") => Some("consumed".into()),
            Some(v) if matches(&v, "returned-unused") => Some("returned-unused".into()),
            None => None,
            _ => return Err(E::Invalid),
        };
        if local
            .as_ref()
            .is_some_and(|v| decision.as_deref() != Some("consumed") || !matches(v, "local-append"))
        {
            return Err(E::Invalid);
        }
        Ok(Some(OpeningRecord {
            command,
            decision,
            local: local.is_some(),
        }))
    }
}

fn evidence(record: &Value, stage: &str) -> Value {
    json!({"dispatch":record["dispatch"],"command":hash(record.to_string().as_bytes()),"stage":stage})
}

impl MatterWrite<'_> {
    fn opening_source(&self, original: &WorkerFollowup) -> Stored<Value> {
        self.verify_worker_followup(original)?;
        let p = &original.plan;
        let op = p["operation"].as_str().ok_or(E::Invalid)?;
        if p["turn"].is_object() {
            let c = &p["turn"];
            let row =
                self.checked_member(original, c["delivery"].as_str().ok_or(E::Invalid)?, c["claim"].as_i64().ok_or(E::Invalid)?)?;
            if row.claim_owner.as_deref() != Some(op)
                || row.target_epoch != c["epoch"]
                || row.delivery_status != v11::DeliveryStatus::Claimed
                || c["content"]
                    != hash(
                        serde_json::to_string(&(&row.body_text, &row.attachments_json))?.as_bytes(),
                    )
                || original.slot.slot_phase != v11::ExecutionSlotPhase::Preparing
                || original.slot.state_revision != c["revision"]
                || original.slot.drain_policy != v11::QueueDrainPolicy::Auto
                || original
                    .head
                    .as_ref()
                    .is_none_or(|h| h.version != c["head"])
            {
                return Err(E::SessionOwned);
            }
            return Ok(json!({"turn":c,"head":original.head,"slot":original.slot}));
        }
        let (anchor,fingerprint):(String,String)=self.db.query_row(
            "SELECT s.anchor_key,s.fingerprint FROM matter_dispatch_slots s JOIN matter_idempotency i
                  ON i.scope=s.scope AND i.operation_id=s.operation AND i.receipt_json=s.receipt
               WHERE s.scope=? AND s.operation=? AND s.run_id=? AND i.matter_id=?",
            params![self.scope,op,original.session,original.matter], |r|Ok((r.get(0)?,r.get(1)?)))?;
        // A default synthesized for a missing scheduler row is not a stored slot.
        let has_slot = v11::has_scheduler_slots_table(self.db).map_err(|_|E::Unavailable)?
            && self.db.prepare("SELECT 1 FROM worker_scheduler_slots WHERE scope=? AND target_kind=? AND target_id=?")?
                .exists(params![self.scope,v11::DeliveryTargetKind::MatterRun.as_str(),original.session])?;
        Ok(
            json!({"anchor":anchor,"fingerprint":fingerprint,"head":original.head,
            "slot":has_slot.then_some(&original.slot)}),
        )
    }

    fn append_opening(&self, original: &Source, key: &str, record: &Value) -> Stored<()> {
        let raw = record.to_string();
        let op = original.operation()?;
        if self.db.execute("INSERT INTO control_operations
            (scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
            VALUES(?1,?2,?3,?2,?4,'committed',?5,?6,?7) ON CONFLICT DO NOTHING",
            params![self.scope,key,op,hash(raw.as_bytes()),original.matter().unwrap_or(original.session()),raw,chrono::Utc::now().timestamp_millis()])?!=1 {
            return Err(E::OperationConflict)
        }
        Ok(())
    }
}

impl MatterStore {
    fn pin_opening<G>(
        &self,
        token: &ConversationExecutionToken,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<(G, [crate::DirectoryLock; 2])> {
        let home = self
            .path
            .parent()
            .and_then(std::path::Path::parent)
            .ok_or(E::Invalid)?;
        Ok((
            pin().ok_or(E::SessionOwned)?,
            token.try_hold_opening(home).ok_or(E::SessionOwned)?,
        ))
    }

    pub fn issue_peer_opening<G>(
        &self,
        scope: &str,
        original: WorkerFollowup,
        token: &ConversationExecutionToken,
        message: &str,
        body: &OpeningBody,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<OpeningIssue> {
        let (native, owner) = (token.identity(), token.owner());
        let p = &original.plan;
        // Ordinary checkpoint() writes planApprovalId only for approval
        // workflows. approvalRequired itself belongs to blocked selection.
        if !native.valid()
            || !owner.complete()
            || message.is_empty()
            || p["conversation"] != native.conversation_id
            || p["admission"]["identity"]["runRuntimeKind"] != "peer"
            || p["attempt"] != 1
            || p["phase"] != "running"
            || !(p["approvalRequired"].is_null() || p["approvalRequired"] == false)
            || !p["approval"].is_null()
            || !p["gate"].is_null()
            || body.member.as_ref().map(|m| m.0.as_str()) != p["turn"]["delivery"].as_str()
            || original.epoch != 0
        {
            return Err(E::SessionOwned);
        }
        let digest = hash(body.prompt.as_bytes());
        let binding = body.digest()?;
        let issue = |tx: &MatterWrite<'_>| -> Stored<OpeningIssue> {
            let p = &original.plan;
            let source = tx.opening_source(&original)?;
            let op = p["operation"].as_str().ok_or(E::Invalid)?;
            if tx.opening(&original.matter, op)?.is_some() {
                return Err(E::OperationConflict);
            }
            if !tx.db.prepare("SELECT 1 FROM authorized_run_slots r JOIN worker_checkpoints c USING(run_id)
                WHERE r.scope=? AND r.run_id=? AND c.plan_id=? AND c.version=?
                AND coalesce(r.contract_json->>'executionMode',r.contract_json->>'execution_mode')='read_only_research'
                AND c.resume_json->>'inputId'=? AND c.resume_json->>'instruction'=?
                AND c.resume_json->>'supersedes' IS NULL AND c.resume_json->>'followUpPrompt' IS NULL
                AND c.resume_json->>'pendingSteerSeq' IS NULL AND c.resume_json->>'followUpDirectHandoff' IS NULL
                AND NOT EXISTS(SELECT 1 FROM matter_runs a WHERE a.scope=r.scope AND a.matter_id=r.matter_id
                    AND a.run_id<>r.run_id AND a.state IN ('reserved','running','waiting'))")?
                .exists(params![scope,p["run"].as_str(),p["plan"].as_str(),p["version"].as_i64(),p["prepare"].as_str().unwrap_or(op),body.goal])? {
                return Err(E::SessionOwned)
            }
            let deadline:i64=tx.db.query_row("SELECT min(w.lease_until,l.heartbeat_at_ms+l.ttl_ms)
                FROM workspace_writer w JOIN matter_run_leases l ON l.run_id=? WHERE w.workspace_id=?",
                params![p["run"].as_str().ok_or(E::Invalid)?,scope],|r|r.get(0))?;
            // One dispatch per original key. Do not persist a redeemable secret.
            let dispatch = json!([scope, ISSUE, op]);
            let record = json!({"scope":scope,"operation":op,"matter":original.matter,"session":original.session,
                "epoch":original.epoch,"bot":p["bot"],"logical":p["logical"],"run":p["run"],"version":p["runVersion"],
                "prepared":p["prepared"],"attempt":p["attempt"],"dispatch":dispatch,"message":message,
                "bodyDigest":digest,"binding":binding,"bytes":body.prompt.len(),"position":0,"writer":p["writer"],"generation":p["generation"],
                "lease":p["lease"],"until":deadline,"checkpoint":p["version"],"plan":p["plan"],
                "execution":p["execution"],"admission":p["admission"],"origin":p["selection"]["origin"],
                "native":native,"owner":owner,"source":source,
                "planDigest":hash(p.to_string().as_bytes())});
            let original = Source::Matter(original);
            tx.append_opening(&original, ISSUE, &record)?;
            Ok(OpeningIssue { original, record })
        };
        self.pinned_command(scope, || self.pin_opening(token, pin), issue, |_| {})
    }

    pub fn issue_standalone<G>(
        &self,
        scope: &str,
        start: StandaloneStart,
        token: &ConversationExecutionToken,
        message: &str,
        body: &OpeningBody,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<OpeningIssue> {
        let (native, owner) = (token.identity(), token.owner());
        if !native.valid()
            || !owner.complete()
            || message.is_empty()
            || start.1["conversation"] != native.conversation_id
            || start.1["admission"]["identity"]["runRuntimeKind"] != "peer"
            || start.0["goalDigest"] != hash(body.goal.as_bytes())
            || body.member.as_ref().map(|m| m.0.as_str()) != start.0["delivery"].as_str()
        {
            return Err(E::SessionOwned);
        }
        let binding = body.digest()?;
        let digest = hash(body.prompt.as_bytes());
        self.pinned_command(scope,||self.pin_opening(token,pin),|tx|{
            let p=&start.0;
            tx.standalone_started(p)?;
            let (_,_,until)=tx.standalone_authority(p)?;
            let record=json!({"scope":scope,"operation":p["operation"],"session":p["session"],"bot":p["bot"],
                "logical":p["logical"],"plan":p["plan"],"attempt":p["attempt"],"execution":p["execution"],
                "admission":start.1["admission"],"message":message,"dispatch":[scope,ISSUE,p["operation"]],
                "bodyDigest":digest,"binding":binding,"bytes":body.prompt.len(),"position":0,
                "native":native,"owner":owner,"source":p,"until":until});
            let original=Source::Standalone(start);
            if original.read(tx)?.is_some(){return Err(E::OperationConflict)}
            tx.append_opening(&original,ISSUE,&record)?;
            Ok(OpeningIssue{original,record})
        },|_|{})
    }
}

impl OpeningIssue {
    fn recipient(&self, token: &ConversationExecutionToken) -> Stored<()> {
        if self.record["native"] != json!(token.identity())
            || self.record["owner"] != json!(token.owner())
        {
            return Err(E::SessionOwned);
        }
        Ok(())
    }

    fn check(&self, tx: &MatterWrite<'_>, decision: Option<&str>) -> Stored<()> {
        let prior = self.original.read(tx)?.ok_or(E::Invalid)?;
        if prior.command != self.record || prior.local || prior.decision.as_deref() != decision {
            return Err(E::OperationConflict);
        }
        Ok(())
    }

    fn live(&self, tx: &MatterWrite<'_>, decision: Option<&str>) -> Stored<()> {
        if self.original.live(tx)? != self.record["source"] {
            return Err(E::SessionOwned);
        }
        self.check(tx, decision)?;
        if chrono::Utc::now().timestamp_millis()
            >= self.record["until"].as_i64().ok_or(E::Invalid)?
        {
            return Err(E::SessionOwned);
        }
        Ok(())
    }

    // Only the one original recipient can return its unspent object.
    pub fn return_unused(
        self,
        store: &MatterStore,
        scope: &str,
        token: &ConversationExecutionToken,
    ) -> Stored<()> {
        self.recipient(token)?;
        store.write(scope, |tx| {
            self.check(tx, None)?;
            tx.append_opening(
                &self.original,
                DECISION,
                &evidence(&self.record, "returned-unused"),
            )
        })
    }

    pub fn consume<G>(
        self,
        store: &MatterStore,
        scope: &str,
        token: &ConversationExecutionToken,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<OpeningUse> {
        self.recipient(token)?;
        store.pinned_command(
            scope,
            || store.pin_opening(token, pin),
            |tx| {
                self.live(tx, None)?;
                tx.append_opening(
                    &self.original,
                    DECISION,
                    &evidence(&self.record, "consumed"),
                )
            },
            |_| {},
        )?;
        Ok(OpeningUse(self))
    }
}

impl OpeningUse {
    // Only move the owned string into the original empty destination after SQL
    // ended, before releasing the claim. No I/O or user callback at this edge.
    #[allow(clippy::too_many_arguments)]
    pub fn transfer<G>(
        self,
        store: &MatterStore,
        scope: &str,
        token: &ConversationExecutionToken,
        pin: impl FnOnce() -> Option<G>,
        body: OpeningBody,
        contract: &mut DelegatedTaskContract,
        message: &mut Value,
        cancelled: impl FnOnce() -> bool,
    ) -> Stored<OpeningTransfer> {
        self.0.recipient(token)?;
        if !message["content"].is_null()
            || !message["attachments"].is_null()
            || self.0.record["bodyDigest"] != hash(body.prompt.as_bytes())
            || self.0.record["binding"] != body.digest()?
            || body.binding != hash(&serde_json::to_vec(contract)?)
            || self.0.original.session() != contract.session_id
            || contract.matter_id.as_deref() != self.0.original.matter()
        {
            return Err(E::Invalid);
        }
        let until = self.0.record["until"].as_i64().ok_or(E::Invalid)?;
        store.pinned_command(
            scope,
            || store.pin_opening(token, pin),
            |tx| self.0.live(tx, Some("consumed")),
            |_| {
                if chrono::Utc::now().timestamp_millis() < until && !cancelled() {
                    contract.goal = body.goal;
                    contract.success_criteria = body.criteria;
                    message["content"] = Value::String(body.prompt);
                    if let Some((_, attachments)) = body.member
                        && attachments.as_array().is_some_and(|a| !a.is_empty())
                    {
                        message["attachments"] = attachments;
                    }
                }
            },
        )?;
        if message["content"].is_null() {
            return Err(E::SessionOwned);
        }
        Ok(OpeningTransfer(self.0))
    }
}

impl OpeningTransfer {
    pub fn local_append<G>(
        self,
        store: &MatterStore,
        scope: &str,
        token: &ConversationExecutionToken,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<()> {
        self.0.recipient(token)?;
        store.pinned_command(
            scope,
            || store.pin_opening(token, pin),
            |tx| {
                self.0.live(tx, Some("consumed"))?;
                tx.append_opening(
                    &self.0.original,
                    LOCAL,
                    &evidence(&self.0.record, "local-append"),
                )?;
                let (c,target)=match &self.0.original{
                    Source::Matter(m)=>(&m.plan["turn"],v11::DeliveryTargetKind::MatterRun),
                    Source::Standalone(s)=>(&s.0,v11::DeliveryTargetKind::StandaloneWorker),
                };
                if c["delivery"].is_string(){
                    let now=chrono::Utc::now().timestamp_millis();
                    let stream=&token.identity().stream_id;
                    let claim_version=c.get("claimVersion").unwrap_or(&c["claim"]).as_i64().filter(|v| *v>=2).ok_or(E::Invalid)?;
                    if tx.db.execute("UPDATE worker_deliveries SET delivery_status='delivered',acked_turn_id=?,claim_owner=NULL,claim_lease_until=NULL,version=version+1,updated_at=? WHERE delivery_id=? AND version=? AND claim_owner=? AND delivery_status='claimed'",params![stream,now,c["delivery"].as_str(),claim_version,c["operation"].as_str()])?!=1{return Err(E::OperationConflict)}
                    v11::set_slot_phase(tx.db,scope,target,self.0.original.session(),v11::ExecutionSlotPhase::StreamingOrTools,Some(stream),Some(false),None,None,None,v11::DeliveryEngineKind::Peer,false,now).map_err(|_|E::Unavailable)?;
                }
                Ok(())
            },
            |_| {},
        )
    }
}
