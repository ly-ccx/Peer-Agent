//! Private native tool journal. No conversation file is opened for L.
//! After sealing, only terminal observations are staged. They become durable
//! with the final agent_turn, never in a second transaction after answered.
use super::*;
use crate::{HistorySnapshot, StoreError, history::ExecutionSource};
use peer_protocol::{
    ConversationDispatchPhase as Dispatch, ConversationExecution as Run,
    ConversationExecutionPhase as Phase,
};
use std::sync::{Arc, Mutex};

// Keep the version guard and connection for exactly this execution. Each
// recorder operation still opens a fresh transaction and checks the lease.
// Reopening SQLite for every process observation can exhaust the Git budget.
#[derive(Clone)]
pub struct ForegroundSession(Arc<Mutex<(Session, MatterKernelV10)>>);
impl std::fmt::Debug for ForegroundSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForegroundSession").finish_non_exhaustive()
    }
}
#[derive(Debug)]
struct Session {
    surrendered: Option<(Run, Value, Value)>,
    home: PathBuf,
    workspace: String,
    owner: String,
    writer: i64,
    bot: String,
    logical: String,
    generation: i64,
    attempt: String,
    turn: String,
    lease: i64,
    revision: i64,
    durable: i64,
    content: u64,
    run: Option<Run>,
    meta: Value,
    rows: Vec<Value>,
    sealed: bool,
    result: Option<Value>,
    evidence: Option<String>,
    poisoned: bool,
}
fn denied<T>(_: T) -> StoreError {
    StoreError::ExecutionChanged
}
fn coordination(run: &Run) -> Result<String> {
    if !run.valid() || run.usage.is_some() {
        return Err(Error::Fenced);
    }
    Ok(serde_json::to_string(run)?)
}
fn reply(run: &Run) -> Result<Option<&peer_protocol::ConversationPendingTool>> {
    match run.pending_tools.as_slice() {
        [] => Ok(None),
        [p] if p.phase == Dispatch::Dispatching
            && p.capability_id == "local.delegation.post_reply"
            && p.native_process.is_none() =>
        {
            Ok(Some(p))
        }
        _ => Err(Error::Fenced),
    }
}
pub(super) fn state(db: &Connection, c: ForegroundExecution) -> Result<Option<(i64, Run)>> {
    let found=db.query_row("SELECT revision,coordination_json FROM foreground_execution_state WHERE logical_conversation_id=? AND generation=? AND attempt_id=? AND turn_id=?",
      params![c.logical,c.generation,c.attempt,c.turn],|r|Ok((r.get(0)?,r.get::<_,String>(1)?))).optional()?;
    found
        .map(|(rev, s)| Ok((rev, serde_json::from_str(&s)?)))
        .transpose()
}
fn pending_artifact(db: &Connection, c: ForegroundExecution) -> Result<bool> {
    Ok(db.prepare("SELECT 1 FROM foreground_artifacts WHERE attempt_id=? AND turn_id=? AND commit_state IN ('pending','pending_revoked')")?.exists(params![c.attempt,c.turn])?)
}
impl MatterKernelV10 {
    /// Confirms only that local execution stopped. It cannot settle external effects.
    pub fn foreground_stopped(&self, logical: &str, turn: &str) -> Result<bool> {
        let raw:Option<String>=self.db.query_row("SELECT s.coordination_json FROM foreground_execution_state s
        JOIN turn_attempts a USING(logical_conversation_id,attempt_id)
        WHERE s.logical_conversation_id=? AND s.turn_id=? AND a.model_turn_id=s.turn_id
        AND a.attempt_kind='foreground' AND s.phase='closed' AND NOT EXISTS
         (SELECT 1 FROM foreground_artifacts t WHERE t.attempt_id=a.attempt_id AND t.commit_state IN ('pending','pending_revoked'))",params![logical,turn],|r|r.get(0)).optional()?;
        let Some(raw) = raw else { return Ok(false) };
        let run: Run = serde_json::from_str(&raw)?;
        Ok(run.identity.stream_id == turn && closed(&run))
    }
}
pub(super) fn stopped(db: &Connection, c: ForegroundExecution) -> Result<bool> {
    if pending_artifact(db, c)? {
        return Ok(false);
    }
    Ok(state(db, c)?.is_some_and(|(_, run)| closed(&run)))
}
fn closed(run: &Run) -> bool {
    run.valid()
        && run.phase == Phase::Stopped
        && run.permits_new_run()
        && run.handles.is_empty()
        && run.pending_tools.is_empty()
        && run.stop.as_ref().is_some_and(|s| {
            s.handles_ended && s.runner_idle && s.admission_closed && s.owner == run.owner
        })
}
pub(super) fn check_seal(db: &Connection, c: ForegroundExecution) -> Result<()> {
    if pending_artifact(db, c)? {
        return Err(Error::Fenced);
    }
    if let Some((_, run)) = state(db, c)? {
        reply(&run)?;
        if !matches!(run.phase, Phase::Active | Phase::Stopped) {
            return Err(Error::Fenced);
        }
    }
    Ok(())
}
pub(super) fn close(
    db: &Connection,
    c: ForegroundExecution,
    record: &Value,
    tokens: &str,
) -> Result<()> {
    let Some((rev, prior)) = state(db, c)? else {
        return Ok(());
    };
    let proof = &record["nativeClosure"];
    let run: Run = serde_json::from_value(proof["run"].clone())?;
    if proof["revision"] != rev
        || prior.identity != run.identity
        || prior.owner != run.owner
        || !run.permits_new_run()
        || run.phase != Phase::Stopped
        || !run.handles.is_empty()
        || !run.pending_tools.is_empty()
        || run.stop.as_ref().is_none_or(|s| {
            !s.handles_ended || !s.runner_idle || !s.admission_closed || s.owner != run.owner
        })
    {
        return Err(Error::Fenced);
    }
    if let Some(call) = reply(&prior)? {
        let m = &proof["result"];
        let segment = m["segments"]
            .as_array()
            .and_then(|v| v.iter().find(|v| v["toolCallId"] == call.tool_call_id))
            .ok_or(Error::Fenced)?;
        if m["id"] != call.message_id
            || m["turnId"] != c.turn
            || segment["result"]["status"] != "success"
            || proof["evidence"].as_str().is_none_or(str::is_empty)
            || proof["call"] != call.tool_call_id
            || proof["dispatch"] != call.dispatch_id
        {
            return Err(Error::Fenced);
        }
        let raw = serde_json::to_string(m)?;
        one(db.execute(
            "INSERT INTO foreground_execution_records VALUES(?,?,?,?,?,?,?,?)",
            params![
                c.logical,
                c.generation,
                c.attempt,
                c.turn,
                format!("terminal:{}", call.message_id),
                hash(raw.as_bytes()),
                raw,
                tokens
            ],
        )?)?;
    } else if !proof["result"].is_null() {
        return Err(Error::Fenced);
    }
    one(db.execute("UPDATE foreground_execution_state SET phase='closed',revision=revision+1,coordination_json=? WHERE attempt_id=? AND turn_id=? AND revision=? AND phase IN ('running','closed')",
        params![coordination(&run)?,c.attempt,c.turn,rev])?)
}
// A foreground shell can outlive its last completed command. After a
// sealed reply admit only the existing driver's exact owned stop observation.
fn shell_completion(prior: &Run, next: &Run, handle: &Value) -> bool {
    use peer_protocol::{NativeProcessState, NativeProcessStop, NativeShellSession};
    if next.phase != Phase::Stopping
        || prior.phase != Phase::Stopping
        || next.owner != prior.owner
        || next.identity != prior.identity
    {
        return false;
    }
    prior.handles.iter().any(|old| {
        let Some(mut shell) = NativeShellSession::from_handle(old) else {
            return false;
        };
        if shell.command.is_some()
            || shell.process.owner != prior.owner
            || shell.process.state != NativeProcessState::Running
            || !shell.process.valid_conversation(&prior.identity)
        {
            return false;
        }
        shell.process.state = NativeProcessState::Ended;
        shell.process.stop_observation = Some(NativeProcessStop::OwnedCompletion);
        shell.handle() == *handle
    })
}
impl Session {
    fn token(&self) -> ForegroundExecution<'_> {
        ForegroundExecution {
            fence: Fence {
                workspace: &self.workspace,
                owner: &self.owner,
                generation: self.writer,
                now: chrono::Utc::now().timestamp_millis(),
            },
            bot: &self.bot,
            logical: &self.logical,
            generation: self.generation,
            attempt: &self.attempt,
            turn: &self.turn,
            lease_generation: self.lease,
        }
    }
    fn check(&mut self, db: &Connection) -> Result<()> {
        let c = self.token();
        let sealed = db.query_row(
            "SELECT timeline_message_id IS NOT NULL FROM turn_attempts WHERE attempt_id=?",
            [c.attempt],
            |r| r.get::<_, bool>(0),
        )?;
        c.check(db, sealed)?;
        if self.poisoned || state(db, c)?.map_or(0, |s| s.0) != self.durable {
            return Err(Error::Fenced);
        }
        self.sealed = sealed;
        Ok(())
    }
    fn snapshot(&self) -> HistorySnapshot {
        let key = hash(
            format!(
                "{}:{}:{}:{}",
                self.logical, self.turn, self.revision, self.content
            )
            .as_bytes(),
        );
        HistorySnapshot {
            history: peer_protocol::PersistedHistory {
                conversation_id: self.logical.clone(),
                content_revision: self.content,
                messages: self.rows.clone(),
                excluded_from_message_id: None,
                requires_runtime_check: false,
            },
            execution: ExecutionSource::new(&key, &self.meta, &[]),
            source_revision: key,
            index_version: None,
        }
    }
    fn publish(&mut self, db: &Connection, run: &Run) -> Result<()> {
        let raw = coordination(run)?;
        if self.sealed {
            let prior = self.run.as_ref().ok_or(Error::Fenced)?;
            if run
                .handles
                .iter()
                .any(|h| !prior.handles.contains(h) && !shell_completion(prior, run, h))
                || run
                    .pending_tools
                    .iter()
                    .any(|p| !prior.pending_tools.contains(p))
                || (run.pending_tools.len() < prior.pending_tools.len() && self.result.is_none())
                || (run.handles == prior.handles
                    && run.pending_tools == prior.pending_tools
                    && run.phase == prior.phase)
                || !matches!(run.phase, Phase::Active | Phase::Stopping | Phase::Stopped)
            {
                self.poisoned = true;
                return Err(Error::Fenced);
            }
        } else {
            if let Some(prior) = &self.run {
                for p in &prior.pending_tools {
                    let next = run
                        .pending_tools
                        .iter()
                        .find(|n| n.tool_call_id == p.tool_call_id);
                    if next.is_none() {
                        if db.prepare("SELECT 1 FROM external_protocol_approvals WHERE attempt_id=? AND phase='open'")?.exists([&self.attempt])? {return Err(Error::Fenced)}
                        if let Some(protocol)=db.query_row("SELECT protocol FROM external_protocol_approvals WHERE attempt_id=? AND turn_id=? AND phase IN ('approved','denied')",params![self.attempt,self.turn],|r|r.get::<_,String>(0)).optional()? {
                            let request=if protocol=="claude" {
                                format!("claude:{}",external_approvals::claude_request(db,self.token(),p)?)
                            } else if p.tool_call_id.starts_with("mcp-") {
                                let key=external_approvals::group_request(self.token(),p,&protocol)?;
                                format!("{protocol}:{key}")
                            } else {
                                let key=p.tool_call_id.strip_prefix(&format!("{protocol}-")).ok_or(Error::Fenced)?;
                                format!("{protocol}:{key}")
                            };
                            one(db.execute("UPDATE external_protocol_approvals SET phase='closed' WHERE attempt_id=? AND turn_id=? AND request_digest=? AND protocol=? AND phase IN ('approved','denied')
                            AND EXISTS(SELECT 1 FROM input_admissions i JOIN turn_attempts a USING(logical_conversation_id,input_id)
                              WHERE a.attempt_id=external_protocol_approvals.attempt_id AND i.input_ref=a.input_ref
                              AND i.generation=external_protocol_approvals.generation
                              AND i.binding_json->>'$.binding.kind'=CASE external_protocol_approvals.protocol WHEN 'claude' THEN 'claude_code' ELSE external_protocol_approvals.protocol END)",params![self.attempt,self.turn,request,protocol])?)?;
                        }
                        if db.prepare("SELECT 1 FROM secondary_read_approvals WHERE attempt_id=? AND phase='open'")?.exists([&self.attempt])? {return Err(Error::Fenced)}
                        db.execute("UPDATE secondary_read_approvals SET phase='closed' WHERE attempt_id=? AND turn_id=? AND tool_call_id=? AND dispatch_id=? AND phase IN ('approved','denied')",params![self.attempt,self.turn,p.tool_call_id,p.dispatch_id])?;
                        db.execute("UPDATE foreground_approvals SET phase='closed',version=version+1 WHERE attempt_id=? AND turn_id=? AND tool_call_id=? AND phase IN ('resumed','dispatched')",params![self.attempt,self.turn,p.tool_call_id])?;
                    } else if p.phase == Dispatch::Prepared
                        && next.is_some_and(|n| n.phase == Dispatch::Dispatching)
                        && db.prepare("SELECT 1 FROM foreground_approvals WHERE attempt_id=? AND turn_id=? AND tool_call_id=?")?.exists(params![self.attempt,self.turn,p.tool_call_id])? {
                            one(db.execute("UPDATE foreground_approvals SET phase='dispatched',version=version+1 WHERE attempt_id=? AND turn_id=? AND tool_call_id=? AND phase='resumed'",params![self.attempt,self.turn,p.tool_call_id])?)?;
                    }
                }
            }
            if self.durable == 0 {
                one(db.execute("INSERT INTO foreground_execution_state SELECT ?1,?2,coalesce((SELECT attempt_no FROM background_admissions WHERE attempt_id=?3),count(*)),?3,?4,1,'running',?5 FROM turn_attempts WHERE logical_conversation_id=?1 AND input_id=(SELECT input_id FROM turn_attempts WHERE attempt_id=?3)",params![self.logical,self.generation,self.attempt,self.turn,raw])?)?;
            } else {
                let phase = match run.phase {
                    Phase::Stopped => "closed",
                    Phase::RecoveryRequired => "unknown",
                    _ => "running",
                };
                one(db.execute("UPDATE foreground_execution_state SET revision=revision+1,coordination_json=?,phase=? WHERE attempt_id=? AND turn_id=? AND revision=? AND phase='running'",params![raw,phase,self.attempt,self.turn,self.durable])?)?;
            }
            self.durable += 1;
        }
        self.run = Some(run.clone());
        self.revision += 1;
        Ok(())
    }
}
impl ForegroundSession {
    pub fn new(home: &Path, c: ForegroundExecution) -> Result<Self> {
        let k = MatterKernelV10::open_live(home)?;
        c.check(&k.db, false)?;
        let mut durable = 0;
        let mut content = 0;
        let mut surrendered = None;
        if let Some((revision, run)) = state(&k.db, c)? {
            let (id,call,digest):(String,String,String)=k.db.query_row("SELECT approval_id,tool_call_id,prepared_digest FROM foreground_approvals WHERE attempt_id=? AND turn_id=? AND phase='yielded' AND prepared_revision=?",params![c.attempt,c.turn,revision],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
            if approvals::prepared(&k.db, c, &call)? != (revision, digest, true) {
                return Err(Error::Fenced);
            }
            let step_id = &run.pending_tools[0].message_id;
            let (raw,hash_value):(String,String)=k.db.query_row("SELECT record_json,digest FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND record_json->>'id'=? ORDER BY rowid DESC LIMIT 1",params![c.attempt,c.turn,step_id],|r|Ok((r.get(0)?,r.get(1)?)))?;
            if hash(raw.as_bytes()) != hash_value {
                return Err(Error::DigestConflict);
            }
            let saved = k
                .foreground_execution(c, &format!("approval:{id}"))?
                .ok_or(Error::Fenced)?;
            content = k.db.query_row(
                "SELECT count(*) FROM foreground_execution_records WHERE attempt_id=?",
                [c.attempt],
                |r| r.get(0),
            )?;
            durable = revision;
            surrendered = Some((run, serde_json::from_str(&raw)?, saved));
        }
        let session = Session {
            surrendered,
            home: home.into(),
            workspace: c.fence.workspace.into(),
            owner: c.fence.owner.into(),
            writer: c.fence.generation,
            bot: c.bot.into(),
            logical: c.logical.into(),
            generation: c.generation,
            attempt: c.attempt.into(),
            turn: c.turn.into(),
            lease: c.lease_generation,
            revision: 0,
            durable,
            content,
            run: None,
            meta: Value::Null,
            rows: vec![],
            sealed: false,
            result: None,
            evidence: None,
            poisoned: false,
        };
        Ok(Self(Arc::new(Mutex::new((session, k)))))
    }
    fn access<T>(
        &self,
        op: impl FnOnce(&mut Session, &Connection) -> std::result::Result<T, StoreError>,
    ) -> std::result::Result<T, StoreError> {
        let mut locked = self.0.lock().map_err(denied)?;
        let (s, k) = &mut *locked;
        let tx =
            k.db.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(denied)?;
        s.check(&tx).map_err(denied)?;
        let out = op(s, &tx)?;
        tx.commit().map_err(denied)?;
        Ok(out)
    }
    pub fn surrendered(&self) -> std::result::Result<Option<(Run, Value, Value)>, StoreError> {
        self.access(|s, _| Ok(s.surrendered.clone()))
    }
    pub fn bind(
        &self,
        w: &str,
        l: &str,
        turn: &str,
        meta: &Value,
    ) -> std::result::Result<(), StoreError> {
        self.access(|s,_|{
            if s.workspace!=w || s.logical!=l || s.turn!=turn || s.run.is_some() || meta["workspaceId"]!=w || meta["role"]!="project_agent"{return Err(StoreError::OutOfScope)}
            s.meta=json!({"id":l,"role":"project_agent","mode":meta["mode"],"workspaceId":w,"workspacePath":meta["workspacePath"]});Ok(())
        })
    }
    pub(crate) fn view(
        &self,
        id: &str,
    ) -> std::result::Result<(HistorySnapshot, Option<Run>, Value), StoreError> {
        let mut locked = self.0.lock().map_err(denied)?;
        let (s, k) = &mut *locked;
        if s.logical != id {
            return Err(StoreError::OutOfScope);
        }
        let tx = k.db.unchecked_transaction().map_err(denied)?;
        if s.check(&tx).is_err() {
            let c = s.token();
            c.check_state(&tx, false, "parked").map_err(denied)?;
            if s.poisoned
                || state(&tx, c)
                    .map_err(denied)?
                    .as_ref()
                    .is_none_or(|(v, r)| *v != s.durable || s.run.as_ref() != Some(r))
            {
                return Err(StoreError::ExecutionChanged);
            }
        }
        Ok((s.snapshot(), s.run.clone(), s.meta.clone()))
    }
    pub(crate) fn publish(
        &self,
        run: &Run,
        prior: &HistorySnapshot,
    ) -> std::result::Result<HistorySnapshot, StoreError> {
        self.access(|s, db| {
            if run.identity.conversation_id != s.logical
                || run.identity.stream_id != s.turn
                || !s.snapshot().same_execution_source(prior)
                || run.revision != s.run.as_ref().map_or(1, |r| r.revision + 1)
            {
                return Err(StoreError::ExecutionChanged);
            }
            s.publish(db, run).map_err(denied)?;
            Ok(s.snapshot())
        })
    }
    pub(crate) fn commit(
        &self,
        expected: &HistorySnapshot,
        row: &Value,
        patch: bool,
    ) -> std::result::Result<crate::MessageCommit, StoreError> {
        self.access(|s, db| {
            let id = row["id"].as_str().ok_or(StoreError::InvalidInput)?;
            if !s.snapshot().same_execution_source(expected)
                || row["kind"] != "direct_tool_step"
                || row["turnId"] != s.turn
            {
                return Err(StoreError::VersionChanged);
            }
            let index = s.rows.iter().position(|m| m["id"] == id);
            if index.is_some() != patch {
                return Err(StoreError::ExecutionChanged);
            }
            if s.sealed {
                let p = reply(s.run.as_ref().ok_or(StoreError::ExecutionChanged)?)
                    .map_err(denied)?
                    .ok_or(StoreError::ExecutionChanged)?;
                if !patch || id != p.message_id || s.result.is_some() {
                    s.poisoned = true;
                    return Err(StoreError::ExecutionChanged);
                }
                s.result = Some(row.clone());
            } else {
                let raw = serde_json::to_string(row).map_err(denied)?;
                let key = format!("tool:{}:{id}", s.content);
                let tokens =
                    super::foreground_records::memory_tokens(db, row, &[]).map_err(denied)?;
                db.execute(
                    "INSERT INTO foreground_execution_records VALUES(?,?,?,?,?,?,?,?)",
                    params![
                        s.logical,
                        s.generation,
                        s.attempt,
                        s.turn,
                        key,
                        hash(raw.as_bytes()),
                        raw,
                        tokens
                    ],
                )
                .map_err(denied)?;
            }
            if let Some(i) = index {
                s.rows[i] = row.clone()
            } else {
                s.rows.push(row.clone())
            }
            s.content += 1;
            Ok(crate::MessageCommit {
                snapshot: s.snapshot(),
                already_committed: false,
            })
        })
    }
    pub fn evidence(
        &self,
        call: &str,
        evidence: Option<&str>,
    ) -> std::result::Result<(), StoreError> {
        self.access(|s, _| {
            if s.sealed {
                let p = reply(s.run.as_ref().ok_or(StoreError::ExecutionChanged)?)
                    .map_err(denied)?
                    .ok_or(StoreError::ExecutionChanged)?;
                if p.tool_call_id != call || s.evidence.is_some() {
                    s.poisoned = true;
                    return Err(StoreError::ExecutionChanged);
                }
                s.evidence = Some(
                    evidence
                        .filter(|v| !v.is_empty())
                        .ok_or(StoreError::ExecutionChanged)?
                        .into(),
                );
            }
            Ok(())
        })
    }
    pub(super) fn terminal(&self, record: &Value) -> std::result::Result<Value, StoreError> {
        self.access(|s,db|{
            let mut m=record.clone();
            if let Some((revision,prior))=state(db,s.token()).map_err(denied)?{
                let p=reply(&prior).map_err(denied)?;
                m["nativeClosure"]=json!({"run":s.run,"revision":revision,"evidence":s.evidence,"result":s.result,"call":p.map(|p|&p.tool_call_id),"dispatch":p.map(|p|&p.dispatch_id)});
            }
            Ok(m)
        })
    }
}

impl MatterKernelV10 {
    /// Approval UI observes one live unsealed run. Recheck the original
    /// argument digest and policy in the RPC before offering any decision.
    pub fn foreground_approvals(
        &self,
        w: &str,
        b: &str,
        l: &str,
        now: i64,
    ) -> Result<Vec<(Run, Vec<Value>)>> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        let mut query=tx.prepare("SELECT s.coordination_json,a.attempt_id FROM foreground_execution_state s
        JOIN logical_conversations c USING(logical_conversation_id) JOIN workspace_writer w USING(workspace_id)
        JOIN turn_attempts a ON a.attempt_id=s.attempt_id AND a.model_turn_id=s.turn_id AND a.logical_conversation_id=s.logical_conversation_id
        WHERE c.workspace_id=?1 AND c.bot_id=?2 AND c.logical_conversation_id=?3 AND w.mode='active' AND w.lease_until>?4
        AND a.lease_owner=w.owner AND a.state IN ('parked','running') AND a.lease_until>?4 AND a.timeline_message_id IS NULL
        AND s.phase='running' AND s.generation=coalesce((SELECT max(generation) FROM foreground_boundaries WHERE logical_conversation_id=?3),0)")?;
        let mut result = Vec::new();
        for row in query.query_map(params![w, b, l, now], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (raw, id) = row?;
            let run: Run = serde_json::from_str(&raw)?;
            if !run.valid() || run.identity.conversation_id != l {
                return Err(Error::Fenced);
            }
            let mut rows = Vec::new();
            for p in &run.pending_tools {
                if let Some((raw,digest))=tx.query_row("SELECT record_json,digest FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND logical_conversation_id=? AND record_json->>'id'=? AND record_json->>'kind'='direct_tool_step' ORDER BY rowid DESC LIMIT 1",params![id,run.identity.stream_id,l,p.message_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
                if hash(raw.as_bytes())!=digest{return Err(Error::DigestConflict)}
                rows.push(serde_json::from_str(&raw)?);
            }
            }
            result.push((run, rows));
        }
        Ok(result)
    }
    /// Only the legacy process/details reader may project settled tool facts.
    pub fn settled_foreground_process(
        &self,
        w: &str,
        b: &str,
        l: &str,
        message: &str,
    ) -> Result<Option<SettledForegroundProcess>> {
        super::super::erasure::check_pending(&self.db).map_err(|_| Error::Fenced)?;
        let row=self.db.query_row("SELECT r.turn_id,r.record_json,r.digest FROM turn_attempts a
          JOIN logical_conversations c USING(logical_conversation_id)
          JOIN foreground_execution_records r ON r.logical_conversation_id=a.logical_conversation_id AND r.turn_id=a.model_turn_id AND r.attempt_id=a.attempt_id AND r.record_id=r.turn_id
          WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=? AND a.timeline_message_id=? AND a.state='answered' AND r.record_json IS NOT NULL",
          params![w,b,l,message],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
        let Some((turn, raw, digest)) = row else {
            return Ok(None);
        };
        if hash(raw.as_bytes()) != digest {
            return Err(Error::DigestConflict);
        }
        let m: Value = serde_json::from_str(&raw)?;
        if m["kind"] != "agent_turn" || m["turnId"] != turn {
            return Err(Error::Corrupt);
        }
        let mut spans: Vec<peer_protocol::reply_trace::ReplyTraceModelSpan> =
            serde_json::from_value(m["meta"]["diagnosticTiming"]["modelSpans"].clone())
                .unwrap_or_default();
        for span in &mut spans {
            span.text = None;
        }
        Ok(Some(SettledForegroundProcess {
            reply_details: reply_details(&m["meta"]),
            turn,
            rounds: m["rounds"].as_array().cloned().unwrap_or_default(),
            spans,
            summary: serde_json::from_value(m["meta"]["traceSummary"].clone()).ok(),
            started_at: m["meta"]["diagnosticTiming"]["startedAt"]
                .as_str()
                .map(str::to_owned),
        }))
    }
}
mod artifacts;

// Only scalar reply facts may cross the private journal boundary.
fn reply_details(meta: &Value) -> Value {
    let identity = &meta["runtimeIdentity"];
    let mut out = json!({});
    for (key, value) in [
        ("runtimeKind", &identity["runRuntimeKind"]),
        ("modelId", meta.get("modelId").unwrap_or(&identity["model"])),
        ("effort", &identity["effort"]),
    ] {
        if let Some(s) = value.as_str().filter(|s| !s.is_empty() && s.len() <= 512) {
            out[key] = json!(s);
        }
    }
    if let Some(ms) = meta["diagnosticTiming"]["durationMs"].as_u64() {
        out["durationMs"] = json!(ms);
    }
    for key in [
        "used",
        "size",
        "inputTokens",
        "outputTokens",
        "cacheReadTokens",
        "cachedInputTokens",
        "cacheWriteTokens",
    ] {
        if let Some(n) = meta["runtimeContextUsage"][key].as_u64() {
            out["runtimeContextUsage"][key] = json!(n);
        }
    }
    let usage = &meta["usage"];
    for field in [
        "inputTokens",
        "outputTokens",
        "cacheReadTokens",
        "cacheWriteTokens",
    ] {
        if let Some(n) = usage[field].as_u64() {
            out["usage"][field] = json!(n);
        }
    }
    if let (Some(amount), Some(unit)) = (
        usage["estimatedCost"]
            .as_str()
            .and_then(peer_protocol::DecimalAmount::parse),
        usage["currency"]
            .as_str()
            .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase())),
    ) {
        out["usage"]["estimatedCost"] = json!(amount);
        out["usage"]["currency"] = json!(unit);
        if let Some(
            source @ ("subscription_reference"
            | "subscription_equivalent"
            | "catalog_estimate"
            | "engine_reported"),
        ) = usage["costSource"].as_str()
        {
            out["usage"]["costSource"] = json!(source);
        }
    } else if let Some(
        reason @ ("missing_model_id"
        | "missing_token_breakdown"
        | "unmatched_model"
        | "gateway_managed"),
    ) = usage["costUnavailableReason"].as_str()
    {
        out["usage"]["costUnavailableReason"] = json!(reason);
    }
    out
}

#[test]
fn reply_details_do_not_forward_private_records() {
    let details = reply_details(
        &json!({"runtimeContextUsage":{"used":95780,"size":258400,"cachedInputTokens":18,"path":"private"},"runtimeIdentity":{"runRuntimeKind":"codex","model":"model-a","effort":"high","accountScope":"private"},"diagnosticTiming":{"durationMs":204,"modelSpans":["private"]},"usage":{"inputTokens":40,"outputTokens":8,"estimatedCost":"0.003","currency":"USD","requestBreakdown":["private"]}}),
    );
    assert_eq!(
        details,
        json!({"runtimeContextUsage":{"used":95780,"size":258400,"cachedInputTokens":18},"runtimeKind":"codex","modelId":"model-a","effort":"high","durationMs":204,"usage":{"inputTokens":40,"outputTokens":8,"estimatedCost":"0.003","currency":"USD"}})
    );
    assert_eq!(reply_details(&Value::Null), json!({}));
}

pub struct SettledForegroundProcess {
    pub reply_details: Value,
    pub turn: String,
    pub rounds: Vec<Value>,
    pub spans: Vec<peer_protocol::reply_trace::ReplyTraceModelSpan>,
    pub summary: Option<peer_protocol::reply_trace::ReplyTraceSummary>,
    pub started_at: Option<String>,
}

/// Presence observes the last terminal record for the registered Bot. Never
/// expose a private turn body, and never reuse stale success after a failure.
pub type BotTurnPresence = (bool, bool, Option<(String, i64)>);
#[derive(Default, Clone)]
pub struct TurnPresenceMemo {
    verified: Option<(String, String, String, String, String, bool)>,
}
impl crate::matter::MatterStore {
    pub fn bot_presence_facts(
        &self,
        scope: &str,
        bot: Option<&str>,
        memo: &mut TurnPresenceMemo,
    ) -> crate::matter::MatterStoreResult<(crate::matter::MatterPresenceFacts, BotTurnPresence)>
    {
        let deadline = crate::ReadDeadline::after(std::time::Duration::from_secs(5));
        let _guard = crate::ReadDeadline::enter(deadline);
        let stamp = self.observation_stamp();
        let prior = stamp.clone();
        let mut next = memo.clone();
        let bot = bot.map(str::to_owned);
        let result = self.query(
            scope,
            crate::matter::MatterQuery::new(move |read| {
                let turn = match bot.as_deref() {
                    None => Default::default(),
                    Some(bot) => {
                        match read.cached_turn_presence(bot, &mut next, prior.as_deref()) {
                            Ok(turn) => turn,
                            // A corrupt completion is not a successful terminal event.
                            Err(Error::DigestConflict) => Default::default(),
                            Err(e) if e.is_busy() => {
                                return Err(crate::matter::MatterStoreError::Busy);
                            }
                            Err(_) => return Err(crate::matter::MatterStoreError::Unavailable),
                        }
                    }
                };
                Ok(((read.presence_facts()?, turn), next))
            }),
        );
        memo.verified = None;
        let (facts, next) = result?.unwrap_or_default();
        let current = self.observation_stamp();
        if crate::ReadDeadline::expired() {
            return Err(crate::matter::MatterStoreError::Busy);
        }
        if stamp == current {
            *memo = next;
        }
        Ok(facts)
    }
}
impl super::super::MatterRead<'_> {
    pub fn bot_turn_presence(&self, bot: &str) -> Result<BotTurnPresence> {
        self.cached_turn_presence(bot, &mut TurnPresenceMemo::default(), None)
    }

    fn cached_turn_presence(
        &self,
        bot: &str,
        memo: &mut TurnPresenceMemo,
        stamp: Option<&str>,
    ) -> Result<BotTurnPresence> {
        let row=self.db.query_row("SELECT a.state,a.model_turn_id,a.updated_at,r.rowid,r.digest
          FROM logical_conversations c JOIN turn_attempts a USING(logical_conversation_id)
          LEFT JOIN foreground_execution_records r ON r.logical_conversation_id=c.logical_conversation_id
          AND r.attempt_id=a.attempt_id AND r.turn_id=a.model_turn_id AND r.record_id=r.turn_id
          WHERE c.workspace_id=? AND c.bot_id=? ORDER BY a.updated_at DESC,a.rowid DESC LIMIT 1",
          params![self.scope,bot],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,i64>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,Option<String>>(4)?))).optional()?;
        let Some((state, turn, at, record_row, digest)) = row else {
            return Ok(Default::default());
        };
        let completion = if let ("answered", Some(turn), Some(rowid), Some(digest)) =
            (state.as_str(), turn, record_row, digest)
        {
            let valid = if let Some((old, w, b, id, d, valid)) = &memo.verified
                && Some(old.as_str()) == stamp
                && w == self.scope
                && b == bot
                && id == &turn
                && d == &digest
            {
                *valid
            } else {
                memo.verified = None;
                let raw: String = self.db.query_row(
                    "SELECT record_json FROM foreground_execution_records WHERE rowid=?",
                    [rowid],
                    |r| r.get(0),
                )?;
                if hash(raw.as_bytes()) != digest {
                    return Err(Error::DigestConflict);
                }
                let record: Value = serde_json::from_str(&raw)?;
                let valid = record["kind"] == "agent_turn"
                    && record["turnId"] == turn
                    && record["meta"]["diagnosticTiming"]["completedForPresence"] == true;
                if let Some(stamp) = stamp {
                    memo.verified = Some((
                        stamp.into(),
                        self.scope.into(),
                        bot.into(),
                        turn.clone(),
                        digest,
                        valid,
                    ));
                }
                valid
            };
            valid.then(|| (format!("turn:{turn}"), at))
        } else {
            None
        };
        Ok((
            matches!(state.as_str(), "preparing" | "running" | "suspended"),
            matches!(state.as_str(), "failed" | "effect_unknown"),
            completion,
        ))
    }
}
