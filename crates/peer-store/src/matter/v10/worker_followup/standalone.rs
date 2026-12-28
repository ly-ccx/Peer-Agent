//! One isolated standalone creation. No matter, run, resource permit or
//! synthetic follow-up is used to obtain the first command.
use super::*;
use crate::matter::MatterStore;
use rusqlite::OptionalExtension;
mod next;
mod question;
const NEXT: &str = "standalone-next";
pub use question::StandaloneQuestion;
const INTENT: &str = "standalone-intent";
const READY: &str = "standalone-ready";
const CLAIM: &str = "standalone-claim";
const START: &str = "standalone-start";

pub struct StandaloneIntent(Value);
pub struct StandaloneWinner(Value);
// Correlates settlement to the actual in-process start. No query can return one.
pub struct StandaloneExit(Value);
pub struct StandaloneStart(pub(super) Value, pub(super) Value);

fn string<'a>(v: &'a Value, k: &str) -> Stored<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(E::Invalid)
}

fn member(plan: &Value) -> Stored<Value> {
    let o = &plan["delegationOrigin"];
    let selection = &o["workerRuntimeSelection"];
    if !o["matterId"].is_null()
        || !plan["checkpointRun"].is_null()
        || !o["planApprovalId"].is_null()
        || o["readOnly"] != true
        || plan["activation"]["kind"] != "accepted_goal"
        || !o["supersededBy"].is_null()
        || !o["workerAdmissionClosed"].is_null()
        || !o["cancellation"].is_null()
        || !o["cancellationRequestedAt"].is_null()
        || !o["directHandoff"].is_null()
        || !o["followUpPrompt"].is_null()
        || o["sessionId"] != plan["conversationId"]
        || selection["binding"]["kind"] != "peer"
        || selection["binding"]["instanceId"] != selection["origin"]["instance"]
        || string(plan, "planId")?.starts_with("plan-matter-")
    {
        return Err(E::SessionOwned);
    }
    Ok(
        json!({"scope":string(o,"workspaceId")?,"bot":string(&selection["origin"],"bot")?,
        "logical":string(o,"parentConversationId")?,"plan":plan["planId"],"session":string(o,"sessionId")?,
        "attempt":string(o,if o["continueWorkerConversation"]==true {"activeAttemptId"}else{"initialAttemptId"})?,"execution":string(o,"executionGeneration")?,
        "goalDigest":hash(string(plan,"goal")?.as_bytes()),"selection":selection,"member":1,"content":hash(serde_json::to_vec(&(string(plan,"goal")?,&plan["successCriteria"],&o["anchorMessageIds"],Vec::<Value>::new()))?.as_slice())}),
    )
}

impl MatterRead<'_> {
    pub(super) fn standalone_phase(&self, op: &str, stage: &str) -> Stored<Value> {
        let (raw,fp):(String,String)=self.db.query_row(
          "SELECT receipt_json,fingerprint FROM control_operations WHERE scope=?1 AND principal=?2 AND method=?2 AND operation_id=?3 AND state='committed'",
          params![self.scope,stage,op],|r|Ok((r.get(0)?,r.get(1)?)))?;
        if hash(raw.as_bytes()) != fp {
            return Err(E::Invalid);
        }
        Ok(serde_json::from_str(&raw)?)
    }
    pub(super) fn standalone_authority(&self, p: &Value) -> Stored<(String, i64, i64)> {
        if p["scope"] != self.scope || self.retired_worker(string(p, "session")?, 0)? {
            return Err(E::SessionOwned);
        }
        self.db.query_row("SELECT w.owner,w.generation,w.lease_until FROM workspace_writer w
             JOIN logical_conversations b ON b.workspace_id=w.workspace_id
             WHERE w.workspace_id=?1 AND b.bot_id=(SELECT bot FROM caller) AND b.bot_id=?2 AND b.logical_conversation_id=?3
             AND w.mode='active' AND w.lease_until>?4 AND NOT EXISTS(SELECT 1 FROM worker_fences f WHERE f.scope=?1 AND f.session_id=?5
             AND (f.fenced OR f.disposition!='active' OR f.generation!=?6 OR f.attempt_id!=?7))",
             params![self.scope,string(p,"bot")?,string(p,"logical")?,chrono::Utc::now().timestamp_millis(),string(p,"session")?,string(p,"execution")?,string(p,"attempt")?],
             |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(Into::into)
    }
    fn current_standalone(&self, p: &Value) -> Stored<()> {
        let (owner, generation, _) = self.standalone_authority(p)?;
        if p["writer"] != owner || p["generation"] != generation {
            return Err(E::SessionOwned);
        }
        Ok(())
    }
    pub(super) fn standalone_started(&self, claim: &Value) -> Stored<()> {
        self.confirm_start(claim)?;
        if claim["delivery"].is_string() {
            self.check_front(claim)?;
        }
        Ok(())
    }
    fn confirm_start(&self, claim: &Value) -> Stored<()> {
        let op = string(claim, "operation")?;
        self.current_standalone(claim)?;
        if self.standalone_phase(
            op,
            if claim["delivery"].is_string() {
                NEXT
            } else {
                CLAIM
            },
        )? != *claim
            || self.standalone_phase(op, START)?["claim"] != hash(claim.to_string().as_bytes())
        {
            return Err(E::OperationConflict);
        }
        Ok(())
    }
}

fn save(tx: &MatterWrite<'_>, stage: &str, p: &Value, v: &Value) -> Stored<()> {
    super::advance::record(
        tx.db,
        tx.scope,
        string(p, "session")?,
        stage,
        string(p, "operation")?,
        v,
        chrono::Utc::now().timestamp_millis(),
    )
    .map_err(|_| E::OperationConflict)
}

impl MatterQuery<String> {
    pub fn standalone_created(op: String) -> Self {
        Self::new(move |r| {
            let p = r.standalone_phase(&op, INTENT)?;
            r.current_standalone(&p)?;
            let ready = r.standalone_phase(&op, READY)?;
            if ready["intent"] != hash(p.to_string().as_bytes()) {
                return Err(E::Invalid);
            }
            Ok(string(&p, "plan")?.into())
        })
    }
}
impl MatterStore {
    pub fn prepare_standalone<G>(
        &self,
        scope: &str,
        operation: &str,
        plan: &Value,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<StandaloneIntent> {
        let mut p = member(plan)?;
        if operation.is_empty()
            || plan["delegationOrigin"]["phase"] != "queued"
            || operation == plan["delegationOrigin"]["inputId"]
        {
            return Err(E::Invalid);
        }
        self.pinned_command(scope,||pin().ok_or(E::SessionOwned),|tx|{
            let (writer,generation,_)=tx.standalone_authority(&p)?;
            if tx.db.prepare("SELECT 1 FROM control_operations WHERE scope=? AND principal=? AND subject_id=?")?.exists(params![scope,INTENT,string(&p,"session")?])?{return Err(E::OperationConflict)}
            p["operation"]=json!(operation);p["writer"]=json!(writer);p["generation"]=json!(generation);
            save(tx,INTENT,&p,&p)?;
            Ok(StandaloneIntent(p))
        },|_|{})
    }

    pub fn select_standalone<G>(
        &self,
        scope: &str,
        plan: &Value,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<StandaloneWinner> {
        let m = member(plan)?;
        let digest = hash(plan.to_string().as_bytes());
        if plan["delegationOrigin"]["phase"] != "queued" || plan["status"] != "accepted" {
            return Err(E::Invalid);
        }
        self.pinned_command(scope,||pin().ok_or(E::SessionOwned),|tx|{
            let op:String=tx.db.query_row("SELECT operation_id FROM control_operations WHERE scope=? AND principal=? AND subject_id=?",params![scope,INTENT,string(&m,"session")?],|r|r.get(0)).optional()?.ok_or(E::NotFound)?;
            let mut p=tx.standalone_phase(&op,INTENT)?;
            tx.current_standalone(&p)?;
            let ready=tx.standalone_phase(&op,READY)?;
            if ready["snapshot"]!=digest || ready["intent"]!=hash(p.to_string().as_bytes()) || !same_member(&p,&m){return Err(E::Invalid)}
            p["snapshot"]=json!(digest);p["claimVersion"]=json!(1);p["claim"]=json!(super::super::id());
            save(tx,CLAIM,&p,&p)?;
            Ok(StandaloneWinner(p))
        },|_|{})
    }
}

fn same_member(p: &Value, m: &Value) -> bool {
    m.as_object()
        .is_some_and(|fields| fields.iter().all(|(k, v)| p[k] == *v))
}

impl StandaloneIntent {
    pub fn ready<G>(
        self,
        store: &MatterStore,
        scope: &str,
        plan: &Value,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<()> {
        let p = self.0;
        if !same_member(&p, &member(plan)?) || plan["delegationOrigin"]["phase"] != "queued" {
            return Err(E::Invalid);
        }
        let ready = json!({"intent":hash(p.to_string().as_bytes()),"snapshot":hash(plan.to_string().as_bytes())});
        store.pinned_command(
            scope,
            || pin().ok_or(E::SessionOwned),
            |tx| {
                tx.current_standalone(&p)?;
                if tx.standalone_phase(string(&p, "operation")?, INTENT)? != p {
                    return Err(E::OperationConflict);
                }
                save(tx, READY, &p, &ready)
            },
            |_| {},
        )
    }
}
impl StandaloneWinner {
    pub fn start<G>(
        self,
        store: &MatterStore,
        scope: &str,
        plan: &Value,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<StandaloneStart> {
        let p = self.0;
        if !same_member(&p, &member(plan)?)
            || plan["delegationOrigin"]["phase"] != "running"
            || !plan["delegationOrigin"]["runtimeAdmission"].is_null()
        {
            return Err(E::Invalid);
        }
        store.pinned_command(
            scope,
            || pin().ok_or(E::SessionOwned),
            |tx| {
                tx.current_standalone(&p)?;
                if p["delivery"].is_string() {
                    tx.check_front(&p)?;
                    if p["snapshot"] != next::snapshot(plan)? {
                        return Err(E::Invalid);
                    }
                } else if tx.standalone_phase(string(&p, "operation")?, CLAIM)? != p {
                    return Err(E::OperationConflict);
                }
                save(
                    tx,
                    START,
                    &p,
                    &json!({"claim":hash(p.to_string().as_bytes())}),
                )?;
                Ok(StandaloneStart(p, Value::Null))
            },
            |_| {},
        )
    }
}
impl StandaloneStart {
    pub fn exit_key(&self) -> StandaloneExit {
        StandaloneExit(self.0.clone())
    }
    pub fn previous(&self) -> Option<&Value> {
        self.0.get("native")
    }
    pub fn bind(mut self, plan: &Value) -> Stored<Self> {
        let o = &plan["delegationOrigin"];
        if !same_member(&self.0, &member(plan)?)
            || o["phase"] != "running"
            || o["runtimeAdmission"]["generation"] != self.0["execution"]
            || o["runtimeAdmission"]["identity"]["attemptId"] != self.0["attempt"]
        {
            return Err(E::SessionOwned);
        }
        if self.previous().is_some() && self.0["snapshot"] != next::snapshot(plan)? {
            return Err(E::SessionOwned);
        }
        self.1 = json!({"admission":o["runtimeAdmission"],"conversation":string(o,"workerConversationId")?});
        Ok(self)
    }
}
