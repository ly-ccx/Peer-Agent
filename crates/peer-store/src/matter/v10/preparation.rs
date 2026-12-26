//! Admission is durable before leaving SQLite. Only its original caller has
//! the capability to finish preparation. A crash never authorizes another Git invocation.
use super::*;
use crate::matter::{MatterRead, MatterStoreError as E, MatterStoreResult as Stored, MatterWrite};

#[derive(Serialize)]
pub struct DispatchPreparation<'a> {
    pub operation: &'a str,
    pub matter: &'a str,
    pub session: &'a str,
    pub brief_revision: u64,
    pub epoch: u64,
    pub attempt: u64,
}
pub struct PreparedWorker<'a> {
    request: DispatchPreparation<'a>,
    workspace: String,
    generation: i64,
    fingerprint: String,
    previous: Option<(String, String, u64)>,
}
pub struct WorkerPresence {
    pub session: String,
    pub epoch: u64,
    pub matter: String,
    pub plan: String,
    pub preparation: String,
    pub state: Option<String>,
    pub outcome: Option<String>,
    pub phase: Option<String>,
    pub runner: Option<String>,
    pub reason: Option<String>,
    pub waiting: bool,
    pub agent_wait: bool,
    pub superseded: bool,
    pub accepted_at: Option<String>,
}
pub struct WorkerCheckpoint {
    pub plan_id: String,
    pub version: u64,
    pub resume: Value,
    pub progress: Value,
}
fn valid_roster_origin(value: &Value) -> bool {
    match (value.get("profileId"), value.get("rosterRevision")) {
        (None, None) => true,
        (Some(id), Some(revision)) => {
            id.as_str()
                .is_some_and(peer_protocol::subagent_roster::valid_id)
                && revision.is_u64()
        }
        _ => false,
    }
}
impl WorkerCheckpoint {
    fn validate(&self) -> Stored<()> {
        if self.plan_id.is_empty()
            || !valid_roster_origin(&self.resume)
            || !self.resume.as_object().is_some_and(|m| {
                m.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "parentConversationId"
                            | "anchorMessageIds"
                            | "inputId"
                            | "surface"
                            | "kind"
                            | "resourceTags"
                            | "requiredCapabilities"
                            | "priority"
                            | "dependsOn"
                            | "executionGeneration"
                            | "modelSelection"
                            | "initialAttemptId"
                            | "runtimeAdmission"
                            | "runtimeSpec"
                            | "runtimeOverride"
                            | "workerRuntimeSelection"
                            | "workerTitle"
                            | "profileId"
                            | "rosterRevision"
                            | "contextHandoffPack"
                            | "requireIndependentVerifier"
                            | "memorySnapshotId"
                            | "supersedes"
                            | "planApprovalId"
                            | "workerConversationId"
                            | "parentCoordinationMaxRounds"
                            | "originWorkspacePath"
                            | "instruction"
                            | "successCriteria"
                            | "createdAt"
                            | "isolation"
                            | "workerTurnLimit"
                            | "workerTurnsUsed"
                            | "autoRetryCount"
                            | "activeAttemptId"
                            | "continueWorkerConversation"
                            | "followUpPrompt"
                            | "followUpDirectHandoff"
                            | "pendingSteerSeq"
                            | "pendingSteerEpoch"
                            | "matterWaitEventId"
                            | "agentWaitMessageId"
                            | "followUp"
                            | "objectiveId"
                            | "directHandoff"
                            | "executionAttemptId"
                    )
                })
            })
            || !self.progress.as_object().is_some_and(|m| {
                m.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "phase"
                            | "runner"
                            | "blockedReason"
                            | "taskStatus"
                            | "evidenceRefs"
                            | "updatedAt"
                            | "approvalId"
                            | "failureCode"
                            | "lastHeartbeatAt"
                            | "attemptId"
                            | "lastProgressAt"
                            | "workerTurnsUsed"
                            | "workerTurnLimit"
                            | "activeEpisode"
                            | "cancellationRequestedAt"
                            | "supersededBy"
                    )
                })
            })
        {
            return Err(E::Invalid);
        }
        Ok(())
    }
}
impl MatterWrite<'_> {
    pub fn begin_worker_preparation<'a>(
        &self,
        p: DispatchPreparation<'a>,
    ) -> Stored<PreparedWorker<'a>> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        if p.operation.is_empty() || p.session.is_empty() || p.attempt==0 || !self.db.prepare(
         "SELECT 1 FROM matter_documents WHERE scope=? AND matter_id=? AND brief_revision=? AND status NOT IN ('cancelled','delivered')")?
          .exists(params![self.scope,p.matter,p.brief_revision])? {return Err(E::Invalid)}
        if p.attempt > 1 && self.db.execute("UPDATE dispatch_preparations SET state='superseded' WHERE scope=? AND matter_id=? AND brief_revision=? AND session_id=? AND epoch=? AND attempt_no=? AND state='blocked' AND operation_id!=?",
           params![self.scope,p.matter,p.brief_revision,p.session,p.epoch,p.attempt-1,p.operation])? != 1 { return Err(E::OperationConflict); }
        if self
            .db
            .prepare("SELECT 1 FROM matter_runs WHERE scope=? AND session_id=? AND epoch=?")?
            .exists(params![self.scope, p.session, p.epoch])?
        {
            return Err(E::OperationConflict);
        }
        let previous = if p.epoch == 0 {
            None
        } else {
            Some(self.previous_checkpoint(&p)?)
        };
        let fingerprint = hash(json!([self.scope, p, previous]).to_string().as_bytes());
        if self.db.execute("INSERT INTO control_operations VALUES(?,'worker-prepare',?,'prepare_worker',?,'unknown',?,NULL,?) ON CONFLICT DO NOTHING",
           params![self.scope,p.operation,fingerprint,p.matter,f.now])? != 1 {return Err(E::OperationConflict)}
        self.db.execute("INSERT INTO dispatch_preparations(scope,matter_id,brief_revision,operation_id,session_id,epoch,attempt_no,generation,state)
            VALUES(?,?,?,?,?,?,?,?,'unknown')",params![self.scope,p.matter,p.brief_revision,p.operation,p.session,p.epoch,p.attempt,f.generation])?;
        Ok(PreparedWorker {
            request: p,
            workspace: self.scope.into(),
            generation: f.generation,
            fingerprint,
            previous,
        })
    }

    // A completed run may hand its plan to exactly the next epoch. A
    // pending finalization, lease or changed checkpoint fences the handoff.
    fn previous_checkpoint(&self, p: &DispatchPreparation<'_>) -> Stored<(String, String, u64)> {
        self.db.query_row("SELECT c.plan_id,c.run_id,c.version FROM worker_plan_heads h
            JOIN worker_checkpoints c USING(plan_id,run_id) JOIN authorized_run_slots r USING(run_id)
            WHERE r.scope=? AND r.matter_id=? AND r.session_id=? AND r.epoch+1=? AND r.brief_revision=?
            AND r.state='settled'
            AND NOT EXISTS(SELECT 1 FROM matter_run_leases l WHERE l.run_id=r.run_id AND l.state='active')
            AND NOT EXISTS(
                SELECT 1 FROM worker_mailbox b
                WHERE b.run_id=r.run_id
                  AND b.state NOT IN ('acked','cancelled')
                  AND NOT (
                      b.kind='settled' AND b.state='leased' AND EXISTS(
                          SELECT 1 FROM turn_attempts a
                          JOIN timeline_outbox t
                            ON t.deterministic_message_id=a.input_ref
                           AND t.target_logical_conversation_id=a.logical_conversation_id
                          WHERE a.state='running'
                            AND t.entity_kind='input' AND t.purpose='input'
                            AND t.payload_json->>'surface'='autonomous_wake'
                            AND t.payload_json->>'sourceMailboxRunId'=b.run_id
                            AND CAST(t.payload_json->>'sourceMailboxEpoch' AS INTEGER)=b.epoch
                            AND CAST(t.payload_json->>'sourceMailboxSeq' AS INTEGER)=b.seq
                      )
                  )
            )",
            params![self.scope,p.matter,p.session,p.epoch,p.brief_revision],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(E::OperationConflict)
    }

    pub fn reserve_prepared_worker(
        &self,
        token: PreparedWorker<'_>,
        run: &Value,
        checkpoint: &WorkerCheckpoint,
    ) -> Stored<String> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        let p = token.request;
        checkpoint.validate()?;
        let contract = &run["executionContract"];
        let worktree = run["git"]["worktreePath"]
            .as_str()
            .is_some_and(|s| !s.is_empty());
        if token.workspace!=self.scope || token.generation!=f.generation || checkpoint.version!=0 ||
          run["state"]!="queued" || run["attemptNo"]!=p.attempt || run["briefRevision"]!=p.brief_revision ||
          run["planId"]!=checkpoint.plan_id || !matches!((contract.get("execution_mode").unwrap_or(&contract["executionMode"]).as_str(),run["executionMode"].as_str()),(Some("read_only_research"),Some("read_only_review"|"read_only_research"))|(Some("write"),Some("write"))) ||
          contract["isolation"]!=if worktree {"worktree"}else{"none"} || run["isolation"]!=contract["isolation"] ||
          !contract["deliveryContract"].is_string() || !self.db.prepare("SELECT 1 FROM matter_documents WHERE scope=? AND matter_id=? AND brief_revision=? AND status NOT IN ('cancelled','delivered')")?.exists(params![self.scope,p.matter,p.brief_revision])?
          {return Err(E::OperationConflict)}
        let mut run = run.clone();
        if let Some(previous) = &token.previous {
            if previous.0 != checkpoint.plan_id || &self.previous_checkpoint(&p)? != previous {
                return Err(E::OperationConflict);
            }
            run["runId"] = json!(id());
            self.db.execute(
                "DELETE FROM frozen_review_pairs WHERE scope=? AND matter_id=? AND review_run=?",
                params![self.scope, p.matter, previous.1],
            )?;
        }
        // A prepared successor has no slot until the explicit activation
        // CAS. Retain even a NULL predecessor pointer across a host crash.
        let prior: Option<Option<String>> = self
            .db
            .query_row(
                "SELECT m.active_run_id FROM matters m JOIN matter_successors s ON s.scope=m.scope
             WHERE m.scope=? AND m.matter_id=? AND s.operation=? AND s.phase='stopping_old'
               AND m.brief_json->>'$.pendingHandoff.request.previous'=s.previous",
                params![self.scope, p.matter, p.operation],
                |r| r.get(0),
            )
            .optional()?;
        self.link_run(p.matter, p.session, p.epoch, &run)?;
        if let Some(previous) = prior {
            self.db.execute(
                "UPDATE matters SET active_run_id=? WHERE scope=? AND matter_id=?",
                params![previous, self.scope, p.matter],
            )?;
        }
        let key:String=self.db.query_row("SELECT run_id FROM matter_runs WHERE scope=? AND matter_id=? AND session_id=? AND epoch=? AND attempt_no=? AND state='reserved'",params![self.scope,p.matter,p.session,p.epoch,p.attempt],|r|r.get(0))?;
        self.db.execute(
            "INSERT INTO worker_checkpoints VALUES(?,?,1,?,?,?)",
            params![
                key,
                checkpoint.plan_id,
                checkpoint.resume.to_string(),
                checkpoint.progress.to_string(),
                f.now
            ],
        )?;
        let changed = match token.previous {
            None => self.db.execute(
                "INSERT INTO worker_plan_heads VALUES(?,?)",
                params![checkpoint.plan_id, key],
            )?,
            Some((plan, prior, _)) => self.db.execute(
                "UPDATE worker_plan_heads SET run_id=? WHERE plan_id=? AND run_id=?",
                params![key, plan, prior],
            )?,
        };
        if changed != 1 {
            return Err(E::OperationConflict);
        }
        if self.db.execute("UPDATE dispatch_preparations SET state='committed',run_id=? WHERE scope=? AND operation_id=? AND generation=? AND state='unknown'",params![key,self.scope,p.operation,f.generation])?!=1 ||
          self.db.execute("UPDATE control_operations SET state='committed',receipt_json=?,updated_at_ms=? WHERE scope=? AND principal='worker-prepare' AND operation_id=? AND fingerprint=? AND state='unknown'",params![json!({"runId":key,"contractDigest":hash(contract.to_string().as_bytes())}).to_string(),f.now,self.scope,p.operation,token.fingerprint])?!=1 {return Err(E::OperationConflict)}
        Ok(key)
    }
    pub fn activate_prepared_successor(
        &self,
        matter: &str,
        previous: &str,
        operation: &str,
        next: &str,
    ) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        // ADR 176 Two-Phase ParentWake (INV-18): if the currently-running
        // `autonomous_wake` turn itself activates a successor run on this Matter,
        // dispatching the successor commits its forward effect — atomically ack
        // that wake turn's leased `settled` mailbox row and settle `matter_results`
        // as `no_reply` (still upgradable to `completed` if a visible reply follows).
        let acked_by_wake = self.db.execute(
            "UPDATE worker_mailbox
             SET state='acked', ack_at=?1, lease_owner=NULL, lease_until=NULL, version=version+1
             WHERE matter_id=?2 AND kind='settled' AND state='leased'
               AND (run_id=?3 OR run_id IN (SELECT run_id FROM matter_runs WHERE scope=?4 AND matter_id=?2 AND session_id=?3))
               AND EXISTS(
                   SELECT 1 FROM turn_attempts a
                   JOIN timeline_outbox t
                     ON t.deterministic_message_id=a.input_ref
                    AND t.target_logical_conversation_id=a.logical_conversation_id
                   WHERE a.state='running'
                     AND t.entity_kind='input' AND t.purpose='input'
                     AND t.payload_json->>'surface'='autonomous_wake'
                     AND t.payload_json->>'sourceMailboxRunId'=worker_mailbox.run_id
                     AND CAST(t.payload_json->>'sourceMailboxEpoch' AS INTEGER)=worker_mailbox.epoch
                     AND CAST(t.payload_json->>'sourceMailboxSeq' AS INTEGER)=worker_mailbox.seq
               )",
            params![f.now, matter, previous, self.scope],
        )?;
        if acked_by_wake > 0 {
            self.db.execute(
                "UPDATE matter_results
                 SET finalization_status='no_reply',
                     timeline_delivery_status='none',
                     version=version+1
                 WHERE workspace_id=?1 AND matter_id=?2 AND finalization_status='running'
                   AND (run_id=?3 OR run_id IN (SELECT run_id FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND session_id=?3))",
                params![self.scope, matter, previous],
            )?;
        }
        // A leased turn still owns the old result. An unknown turn must be
        // reconciled, never hidden behind a replacement.
        if self.db.prepare("SELECT 1 FROM worker_mailbox WHERE matter_id=?2 AND state IN ('leased','unknown')
             AND (run_id=?3 OR run_id IN (SELECT run_id FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND session_id=?3))
             UNION ALL SELECT 1 FROM gate_continuation WHERE matter_id=?2 AND state IN ('leased','unknown')
             AND (run_id=?3 OR run_id IN (SELECT run_id FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND session_id=?3))")?.exists(params![self.scope,matter,previous])? {
            return Err(E::OperationConflict)
        }
        if self.db.execute("UPDATE matters SET active_run_id=?4 WHERE scope=?1 AND matter_id=?2
            AND active_run_id IS (brief_json->>'$.pendingHandoff.request.activeRunId')
            AND EXISTS(SELECT 1 FROM dispatch_preparations p JOIN matter_runs n USING(run_id,scope,matter_id,brief_revision)
               JOIN matter_successors s ON s.scope=p.scope AND s.operation=p.operation_id
               WHERE p.scope=?1 AND p.matter_id=?2 AND p.operation_id=?3 AND p.run_id=?4 AND p.state='committed'
               AND n.state='reserved' AND n.brief_revision=matters.brief_revision AND s.previous=?5 AND s.successor=?4 AND s.phase='activated')
            AND NOT EXISTS(SELECT 1 FROM matter_runs r WHERE r.scope=?1 AND r.matter_id=?2 AND (r.session_id=?5 OR r.run_id=?5) AND r.state!='settled')",
            params![self.scope,matter,operation,next,previous])?!=1{return Err(E::OperationConflict)}
        if self.db.execute("UPDATE worker_mailbox SET state='cancelled',version=version+1
             WHERE matter_id=?2 AND kind='settled' AND state='pending' AND lease_generation=0
             AND (run_id=?3 OR run_id IN (SELECT run_id FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND session_id=?3))",params![self.scope,matter,previous])?==1 {
            if self.db.execute("UPDATE matter_results SET finalization_status='superseded',version=version+1
               WHERE workspace_id=?1 AND matter_id=?2 AND finalization_status='pending'
               AND (run_id=?3 OR run_id IN (SELECT run_id FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND session_id=?3))",params![self.scope,matter,previous])?!=1{
                return Err(E::OperationConflict)
            }
        }else if self.db.prepare("SELECT 1 FROM worker_mailbox WHERE matter_id=?2 AND kind='settled' AND state='pending'
             AND (run_id=?3 OR run_id IN (SELECT run_id FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND session_id=?3))")?.exists(params![self.scope,matter,previous])?{
            return Err(E::OperationConflict)
        }
        Ok(())
    }
    pub fn checkpoint_worker(&self, run: &str, c: &WorkerCheckpoint) -> Stored<u64> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        c.validate()?;
        let prior=self.db.query_row("SELECT r.matter_id,coalesce(c.progress_json->>'phase','queued') FROM worker_checkpoints c
            JOIN matter_runs r USING(run_id) WHERE c.run_id=? AND r.scope=? AND r.state='running'",params![run,self.scope],
            |row|Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?))).optional()?;
        if self.db.execute("UPDATE worker_checkpoints SET version=version+1,resume_json=?,progress_json=json_set(?,'$.workerEvents',json(coalesce(progress_json->'workerEvents','[]'))),updated_at=? WHERE run_id=? AND plan_id=? AND version=? AND EXISTS(
           SELECT 1 FROM authorized_run_slots r JOIN worker_plan_heads h USING(run_id) JOIN matter_documents m USING(scope,matter_id) WHERE r.scope=? AND r.run_id=? AND r.state NOT IN ('settled','effect_unknown') AND r.brief_revision=m.brief_revision)",
           params![c.resume.to_string(),c.progress.to_string(),f.now,run,c.plan_id,c.version,self.scope,run])?!=1 {return Err(E::OperationConflict)}
        if let Some((matter, previous)) = prior
            && let Some(next) = c.progress["phase"].as_str()
        {
            let from = if previous == "verifying" {
                "verifying"
            } else {
                "running"
            };
            if matches!(next, "running" | "verifying") && from != next {
                self.worker_transition(&matter, run, from, next)?;
            }
        }
        Ok(c.version + 1)
    }
}
impl MatterRead<'_> {
    pub fn worker_checkpoint(&self, plan: &str) -> Stored<Option<WorkerCheckpoint>> {
        self.db.query_row("SELECT c.version,c.resume_json,json_remove(c.progress_json,'$.workerEvents') FROM worker_checkpoints c JOIN worker_plan_heads USING(plan_id,run_id) JOIN matter_runs r USING(run_id) JOIN matter_documents m USING(scope,matter_id) WHERE r.scope=? AND c.plan_id=?",params![self.scope,plan],|r|Ok((r.get(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?.map(|(version,resume,progress)|Ok(WorkerCheckpoint{plan_id:plan.into(),version,resume:serde_json::from_str(&resume).map_err(|_|E::Invalid)?,progress:serde_json::from_str(&progress).map_err(|_|E::Invalid)?})).transpose()
    }
}

impl MatterWrite<'_> {
    /// Only a known pre-execution target selection error may be corrected.
    /// Git outcomes without proof stay unknown under the original operation.
    pub fn block_target_selection(
        &self,
        token: PreparedWorker<'_>,
        plan: &str,
        selection: &Value,
        candidates: &[String],
    ) -> Stored<()> {
        self.block_preparation(token, plan, selection, Some(candidates))
    }

    /// The managed root was a file before any Git materialization was attempted.
    pub fn block_worktree_root(
        &self,
        token: PreparedWorker<'_>,
        plan: &str,
        selection: &Value,
    ) -> Stored<()> {
        self.block_preparation(token, plan, selection, None)
    }

    fn block_preparation(
        &self,
        token: PreparedWorker<'_>,
        plan: &str,
        selection: &Value,
        targets: Option<&[String]>,
    ) -> Stored<()> {
        let candidates = targets.unwrap_or_default();
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        let p = token.request;
        if token.workspace != self.scope
            || token.generation != f.generation
            || plan.is_empty()
            || (targets.is_some() && candidates.len() < 2)
            || candidates
                .iter()
                .any(|s| s.is_empty() || s.contains(['/', '\\', '\n', '\r']) || s.len() > 256)
            || !valid_roster_origin(selection)
            || !selection.as_object().is_some_and(|m| {
                m.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "executionMode"
                            | "requestedIsolation"
                            | "originWorkspacePath"
                            | "parentConversationId"
                            | "anchorMessageIds"
                            | "initialAttemptId"
                            | "createdAt"
                            | "inputId"
                            | "surface"
                            | "kind"
                            | "workerRuntimeSelection"
                            | "workerTitle"
                            | "profileId"
                            | "rosterRevision"
                            | "modelSelection"
                            | "resourceTags"
                            | "requiredCapabilities"
                            | "priority"
                            | "executionGeneration"
                            | "requireIndependentVerifier"
                            | "requestedContract"
                            | "approvalRequired"
                    )
                })
            })
        {
            return Err(E::Invalid);
        }
        let diagnostic = if targets.is_none() {
            json!({"reasonCode":"worktree_root_obstructed","stage":"prepare"})
        } else {
            json!({"reasonCode":"needs-target","stage":"select","candidates":candidates.iter().map(|k|json!({"repoKey":k})).collect::<Vec<_>>()})
        };
        let receipt = json!({"sessionId":p.session,"epoch":p.epoch,"attempt":p.attempt,"state":"blocked","reasonCode":diagnostic["reasonCode"]});
        if self.db.execute("UPDATE dispatch_preparations SET state='blocked',plan_id=?,selection_json=?,diagnostic_json=? WHERE scope=? AND operation_id=? AND generation=? AND state='unknown'",params![plan,selection.to_string(),diagnostic.to_string(),self.scope,p.operation,f.generation])?!=1 ||
          self.db.execute("UPDATE control_operations SET state='committed',receipt_json=?,updated_at_ms=? WHERE scope=? AND principal='worker-prepare' AND operation_id=? AND fingerprint=? AND state='unknown'",params![receipt.to_string(),f.now,self.scope,p.operation,token.fingerprint])?!=1 {return Err(E::OperationConflict)}
        Ok(())
    }
    pub fn cancel_blocked_preparations(&self, matter: &str) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        let mut stmt=self.db.prepare("SELECT p.operation_id,p.session_id,m.logical_conversation_id FROM dispatch_preparations p JOIN matter_documents m USING(scope,matter_id) WHERE p.scope=? AND p.matter_id=? AND p.state='blocked'")?;
        let pending = stmt
            .query_map(params![self.scope, matter], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (op, session, l) in pending {
            if self.db.execute("UPDATE dispatch_preparations SET state='cancelled' WHERE scope=? AND operation_id=? AND state='blocked'",params![self.scope,op])?!=1 {return Err(E::OperationConflict)}
            let key = hash(json!([self.scope, matter, op]).to_string().as_bytes());
            v10_timeline::enqueue(
                self.db,
                f,
                &l,
                "preparation",
                &key,
                "cancelled",
                &json!({"matterId":matter,"sessionId":session,"reason":"cancelled"}),
            )
            .map_err(|_| E::Unavailable)?;
        }
        Ok(())
    }
}

// A LEFT JOIN on the compatibility view materializes every historical
// run before filtering. Correlate the document by primary key instead.
// A cancelled preparation has no run and retains JSON null in both fields.
const WORKER_INVENTORY:&str="
        SELECT m.scope,m.owner_bot_id,json_object('workspaceId',p.scope,'matterId',p.matter_id,'sessionId',p.session_id,
        'epoch',p.epoch,'attempt',p.attempt_no,'operation',p.operation_id,'revision',p.brief_revision,
        'title',m.document->>'title','state',p.state,'runId',p.run_id,'planId',coalesce(c.plan_id,p.plan_id),
        'version',c.version,'resume',json(coalesce(c.resume_json,p.selection_json)),'progress',json(c.progress_json),
        'successor',(SELECT s.successor FROM matter_successors s JOIN matter_runs n ON n.scope=s.scope AND n.matter_id=p.matter_id
         AND n.run_id=s.successor WHERE s.scope=p.scope AND s.previous=p.run_id AND s.phase='activated'),
        'reviewRevision',t.review_revision,'resultId',t.result_id,'verification',json(t.verification_json),'diagnostic',json(p.diagnostic_json),'run',json((SELECT document FROM run_documents WHERE run_id=p.run_id)),'binding',json(x.resource_json->'deliveryBinding'),'contract',json((SELECT contract_json FROM run_documents WHERE run_id=p.run_id)))
        FROM dispatch_preparations p JOIN matter_documents m USING(scope,matter_id)
        LEFT JOIN worker_checkpoints c ON c.run_id=p.run_id
        LEFT JOIN run_resources x ON x.run_id=p.run_id LEFT JOIN matter_results t ON t.run_id=p.run_id
        WHERE (p.state IN ('blocked','cancelled') OR (p.state='committed' AND EXISTS(SELECT 1 FROM worker_plan_heads h WHERE h.run_id=p.run_id))) AND (?1 IS NULL OR coalesce(c.plan_id,p.plan_id)=?1)";

impl MatterRead<'_> {
    /// Resolve a single bound Worker from the caller's authenticated snapshot.
    pub fn worker_snapshot(&self, plan: &str, run: &str) -> Stored<Option<Value>> {
        let mut q = self.db.prepare_cached(&format!(
            "{WORKER_INVENTORY} AND p.scope=?2 AND p.run_id=?3 AND p.state='committed'"
        ))?;
        let raw = q
            .query_row(params![plan, self.scope, run], |row| {
                row.get::<_, String>(2)
            })
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(|_| E::Invalid))
            .transpose()
    }
}

const WORKER_KEYS:&str="WHERE p.scope=?1 AND m.owner_bot_id=(SELECT bot FROM caller) AND
    (p.state IN ('blocked','cancelled') OR (p.state='committed' AND EXISTS(SELECT 1 FROM worker_plan_heads h WHERE h.run_id=p.run_id)))";

// Selection records never enter the scheduler. The host builds a transient
// session summary from these fields solely for compatibility and correction.
impl crate::matter::MatterStore {
    // Keep the same head and registration predicates as WORKER_INVENTORY.
    // The two-column wake lookup never touches checkpoint or document bodies.
    fn worker_keys<T: Default>(
        &self,
        scope: &str,
        query: impl FnOnce(&rusqlite::Connection) -> Stored<T>,
    ) -> Stored<T> {
        if self.registration.is_none() {
            return Err(E::Invalid);
        }
        self.read(scope, |read| match read {
            Some(r) => query(r.db),
            None => Ok(T::default()),
        })
    }

    /// Current registered heads only. No compatibility document, contract or tool payload.
    pub fn has_queued_worker(&self, scope: &str) -> Stored<bool> {
        self.worker_keys(scope,|db|Ok(db.query_row("SELECT EXISTS(
            SELECT 1 FROM matter_runs r JOIN worker_plan_heads h USING(run_id)
            JOIN worker_checkpoints c USING(run_id) JOIN matters m USING(scope,matter_id)
            JOIN dispatch_preparations p ON p.run_id=r.run_id
            WHERE r.scope=?1 AND m.owner_bot_id=(SELECT bot FROM caller) AND p.state='committed'
            AND r.state IN ('reserved','running','waiting','stopping')
            AND coalesce(c.progress_json->>'phase','queued') IN ('queued','approved','paused','interrupted'))",
            [scope],|r|r.get(0))?))
    }

    pub fn worker_presence(&self, scope: &str) -> Stored<Vec<WorkerPresence>> {
        self.worker_keys(scope,|db|{
            let mut q=db.prepare(&format!("SELECT p.session_id,p.epoch,p.matter_id,coalesce(c.plan_id,p.plan_id),p.state,
                r.state,t.execution_outcome,c.progress_json->>'phase',c.progress_json->>'$.runner.status',
                coalesce(c.progress_json->>'$.runner.blockedReason',p.diagnostic_json->>'reasonCode'),
                c.progress_json->>'$.runner.waitingOnUser'=1,
                length(c.resume_json->>'agentWaitMessageId')>0,
                length(c.progress_json->>'supersededBy')>0 OR EXISTS(SELECT 1 FROM matter_successors s
                JOIN matter_runs n ON n.scope=s.scope AND n.matter_id=p.matter_id AND n.run_id=s.successor
                WHERE s.scope=p.scope AND s.previous=p.run_id AND s.phase='activated'),
                CASE WHEN r.state='settled' AND a.receipt_json->>'resultRevision'=t.result_id THEN a.receipt_json->>'acceptedAt' END
                FROM dispatch_preparations p JOIN matters m USING(scope,matter_id)
                LEFT JOIN worker_checkpoints c ON c.run_id=p.run_id
                LEFT JOIN matter_runs r ON r.run_id=p.run_id
                LEFT JOIN matter_results t ON t.run_id=p.run_id
                LEFT JOIN control_operations a ON a.scope=r.scope AND a.principal='worker-accept'
                AND a.operation_id=t.result_id AND a.subject_id=r.run_id AND a.state='committed' {WORKER_KEYS}"))?;
            Ok(q.query_map([scope],|r|Ok(WorkerPresence{
                session:r.get(0)?,epoch:r.get(1)?,matter:r.get(2)?,plan:r.get(3)?,preparation:r.get(4)?,
                state:r.get(5)?,outcome:r.get(6)?,phase:r.get(7)?,runner:r.get(8)?,reason:r.get(9)?,
                waiting:r.get::<_,Option<bool>>(10)?.unwrap_or_default(),agent_wait:r.get::<_,Option<bool>>(11)?.unwrap_or_default(),
                superseded:r.get::<_,Option<bool>>(12)?.unwrap_or_default(),accepted_at:r.get(13)?
            }))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn workspace_workers(&self, scope: &str) -> Stored<Vec<Value>> {
        self.worker_keys(scope, |db| {
            let mut stmt = db.prepare(&format!(
                "{WORKER_INVENTORY} AND p.scope=?2 AND m.owner_bot_id=(SELECT bot FROM caller)"
            ))?;
            stmt.query_map(params![Option::<String>::None, scope], |r| {
                r.get::<_, String>(2)
            })?
            .map(|row| serde_json::from_str(&row?).map_err(|_| E::Invalid))
            .collect()
        })
    }

    pub fn pending_worktree_plans(&self) -> Stored<Vec<String>> {
        if !self.path.try_exists().map_err(|_| E::Unavailable)? {
            return Ok(vec![]);
        }
        let mut kernel = self.kernel()?;
        kernel.admit(None)?;
        let tx = kernel.db.transaction()?;
        crate::matter::erasure::check_pending(&tx)?;
        let lookup = self.registration.ok_or(E::Invalid)?;
        let home = self
            .path
            .parent()
            .and_then(Path::parent)
            .ok_or(E::Invalid)?;
        let mut stmt=tx.prepare("SELECT h.plan_id,m.scope,m.owner_bot_id FROM worker_plan_heads h
            JOIN run_resources x USING(run_id) JOIN matter_runs r USING(run_id)
            JOIN matters m ON m.matter_id=r.matter_id AND m.scope=r.scope
            WHERE json_type(x.resource_json,'$.worktreeLifecycle.worktreeOperation.repoCommonDir')='text'")?;
        let mut ids = Vec::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let scope: String = row.get(1)?;
            if lookup(home, &scope) == Some(row.get(2)?) {
                ids.push(row.get(0)?);
            }
        }
        Ok(ids)
    }

    pub fn worker_targets(&self, scope: &str) -> Stored<std::collections::HashMap<String, String>> {
        self.worker_keys(scope, |db|{
            let mut stmt=db.prepare(&format!("SELECT p.session_id,p.matter_id FROM dispatch_preparations p JOIN matters m USING(scope,matter_id) {WORKER_KEYS}"))?;
            Ok(stmt.query_map(params![scope],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn worker_operations(
        &self,
        scope: &str,
    ) -> Stored<std::collections::HashMap<String, (String, String)>> {
        self.worker_keys(scope, |db|{
            let mut stmt=db.prepare(&format!("SELECT p.operation_id,p.matter_id,coalesce(c.plan_id,p.plan_id) FROM dispatch_preparations p JOIN matters m USING(scope,matter_id) LEFT JOIN worker_checkpoints c ON c.run_id=p.run_id {WORKER_KEYS}"))?;
            Ok(stmt.query_map(params![scope],|r|Ok((r.get(0)?,(r.get(1)?,r.get(2)?))))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn successor_plan(
        &self,
        scope: &str,
        matter: &str,
        input: &str,
        previous: &str,
    ) -> Stored<Option<String>> {
        self.worker_keys(scope,|db|{
            let sql=format!("SELECT coalesce(c.plan_id,p.plan_id) FROM dispatch_preparations p JOIN matters m USING(scope,matter_id)
            LEFT JOIN worker_checkpoints c ON c.run_id=p.run_id {WORKER_KEYS}
            AND p.matter_id=?2 AND p.session_id<>?3 AND coalesce(c.resume_json,p.selection_json)->>'inputId'=?4 LIMIT 1");
            Ok(db.query_row(&sql,params![scope,matter,previous,input],|r|r.get(0)).optional()?)
        })
    }

    pub fn worker_session_plans(&self, scope: &str, session: &str) -> Stored<Vec<String>> {
        self.worker_keys(scope, |db|{
            let mut stmt=db.prepare(&format!("SELECT coalesce(c.plan_id,p.plan_id) FROM dispatch_preparations p JOIN matters m USING(scope,matter_id) LEFT JOIN worker_checkpoints c ON c.run_id=p.run_id {WORKER_KEYS} AND p.session_id=?2 ORDER BY p.epoch DESC,p.attempt_no DESC"))?;
            Ok(stmt.query_map(params![scope,session],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn worker_inventory(&self, plan: Option<&str>) -> Stored<Vec<Value>> {
        if !self.path.try_exists().map_err(|_| E::Unavailable)? {
            return Ok(vec![]);
        }
        let mut kernel = self.kernel()?;
        kernel.admit(None)?;
        let tx = kernel.db.transaction()?;
        crate::matter::erasure::check_pending(&tx)?;
        // Resolve the requested head before SQLite visits the document
        // views. The original predicates still verify the projected plan.
        let selected;
        let mut q = if plan.is_some() {
            selected = format!(
                "{WORKER_INVENTORY} AND (p.plan_id=?1 OR p.run_id=(SELECT run_id FROM worker_plan_heads WHERE plan_id=?1))"
            );
            tx.prepare(&selected)?
        } else {
            tx.prepare(WORKER_INVENTORY)?
        };
        let mut records = vec![];
        let mut owners = std::collections::HashMap::new();
        for row in q.query_map([plan], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (scope, bot, raw) = row?;
            if let Some(lookup) = self.registration {
                let home = self
                    .path
                    .parent()
                    .and_then(Path::parent)
                    .ok_or(E::Invalid)?;
                if owners
                    .entry(scope.clone())
                    .or_insert_with(|| lookup(home, &scope))
                    .as_ref()
                    != Some(&bot)
                {
                    continue;
                }
            }
            records.push(serde_json::from_str(&raw).map_err(|_| E::Invalid)?);
        }
        Ok(records)
    }

    /// O(1) indexed lookup for a single worker session in v10 `matters.sqlite`,
    /// avoiding full `goal-plans/` scans on `project.bot.getSession`.
    pub fn worker_inventory_by_session(&self, session_id: &str) -> Stored<Vec<Value>> {
        if session_id.trim().is_empty() || !self.path.try_exists().map_err(|_| E::Unavailable)? {
            return Ok(vec![]);
        }
        let mut kernel = self.kernel()?;
        kernel.admit(None)?;
        let tx = kernel.db.transaction()?;
        crate::matter::erasure::check_pending(&tx)?;
        let sql = format!("{WORKER_INVENTORY} AND p.session_id=?2");
        let mut q = tx.prepare(&sql)?;
        let mut records = vec![];
        let mut owners = std::collections::HashMap::new();
        for row in q.query_map(params![Option::<String>::None, session_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (scope, bot, raw) = row?;
            if let Some(lookup) = self.registration {
                let home = self
                    .path
                    .parent()
                    .and_then(Path::parent)
                    .ok_or(E::Invalid)?;
                if owners
                    .entry(scope.clone())
                    .or_insert_with(|| lookup(home, &scope))
                    .as_ref()
                    != Some(&bot)
                {
                    continue;
                }
            }
            records.push(serde_json::from_str(&raw).map_err(|_| E::Invalid)?);
        }
        Ok(records)
    }
}

impl MatterWrite<'_> {
    pub fn claim_historical_session(
        &self,
        matter: &str,
        session: &str,
        epoch: u64,
        plan: &str,
        anchor: &str,
        digest: &str,
    ) -> Stored<()> {
        self.fence
            .ok_or(E::Unavailable)?
            .check(self.db)
            .map_err(|_| E::Unavailable)?;
        if self
            .db
            .prepare(
                "SELECT 1 FROM dispatch_preparations WHERE scope=?1 AND session_id=?2
            UNION ALL SELECT 1 FROM matter_runs WHERE scope=?1 AND session_id=?2
            UNION ALL SELECT 1 FROM historical_session_claims WHERE scope=?1 AND plan_id=?3",
            )?
            .exists(params![self.scope, session, plan])?
            || self.session_owner(session)?.is_some()
        {
            return Err(E::SessionOwned);
        }
        self.db.execute(
            "INSERT INTO matter_session_owners VALUES(?,?,?)",
            params![self.scope, session, matter],
        )?;
        self.db.execute(
            "INSERT INTO historical_session_claims VALUES(?,?,?,?,?,?,?)",
            params![self.scope, session, matter, epoch, plan, anchor, digest],
        )?;
        Ok(())
    }
}

impl MatterRead<'_> {
    pub fn is_historical_claim(&self, matter: &str, session: &str) -> Stored<bool> {
        Ok(self.db.prepare("SELECT 1 FROM historical_session_claims WHERE scope=? AND matter_id=? AND session_id=?")?.exists(params![self.scope,matter,session])?)
    }
    // Display only. Never expose claimed history to execution or settlement queries.
    pub fn historical_session_page(
        &self,
        matter: &str,
        offset: u32,
        limit: u32,
    ) -> Stored<Vec<Value>> {
        let mut q = self.db.prepare(
            "SELECT session_id,epoch,plan_id,anchor_id FROM historical_session_claims
            WHERE scope=?1 AND matter_id=?2 ORDER BY session_id LIMIT ?3 OFFSET max(0,?4-
            (SELECT count(*) FROM legacy_run_reads WHERE scope=?1 AND matter_id=?2))",
        )?;
        Ok(q.query_map(params![self.scope,matter,limit.min(101),offset],|r|Ok(json!({
            "sessionId":r.get::<_,String>(0)?,"followUpEpoch":r.get::<_,u64>(1)?,
            "planId":r.get::<_,String>(2)?,"originalSource":r.get::<_,String>(3)?,
            "state":"settled","role":"worker","historical":true,"readOnly":true,"endedAt":null
        })))?.collect::<rusqlite::Result<_>>()?)
    }
}
