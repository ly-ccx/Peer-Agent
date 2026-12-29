//! An observation of the original queue and running plan, never a send permit.
//! Re-evaluate it inside the writer transaction. A queued follow-up does not
//! consume a checkpoint version or change the execution lease.
mod admission;
mod desktop;
mod advance;
mod failure;
pub(super) use advance::Advance;
pub use advance::{NextTurn, StartedTurn};
pub(super) use failure::StoppedOpening;
mod opening;
mod standalone;
use super::{DispatchPreparation, hash};
use crate::matter::{
    MatterQuery, MatterRead, MatterStoreError as E, MatterStoreResult as Stored, MatterWrite, v11,
};
pub use opening::*;
use rusqlite::params;
use serde_json::{Value, json};
pub use standalone::*;

#[derive(PartialEq, Eq)]
pub struct WorkerFollowup {
    session: String,
    matter: String,
    epoch: u64,
    plan: Value,
    head: Option<v11::WorkerDeliveryHead>,
    slot: v11::WorkerSchedulerSlot,
}

impl WorkerFollowup {
    pub fn is_claimed_turn(&self) -> bool {
        self.plan["turn"].is_object()
    }
    pub fn has_queue(&self) -> bool {
        self.head.is_some()
    }
    pub fn matches_claim(&self, run: &str, token: i64) -> bool {
        token > 0 && self.plan["run"] == run && self.plan["lease"] == token
    }

    pub fn matches_episode(&self, key: &crate::matter::worktree_fences::WorkerKey) -> bool {
        self.session == key.session_id
            && self.epoch == key.follow_up_epoch
            && self.plan["run"] == key.run_id
            && self.plan["execution"] == key.generation
            && self.plan["initial"] == key.attempt_id
    }
}

impl MatterQuery<WorkerFollowup> {
    pub fn worker_followup(matter: &str, session: &str, epoch: u64) -> Self {
        let (matter, session) = (matter.to_owned(), session.to_owned());
        Self::new(move |r| r.worker_followup(&matter, &session, epoch, None))
    }

    /// Read-only comparison with the original live Peer execution. The
    /// ordinary pre-launch query must still reject a frozen admission.
    pub fn peer_worker_followup(
        matter: &str,
        session: &str,
        epoch: u64,
        conversation: String,
        admission: Value,
    ) -> Self {
        let (matter, session) = (matter.to_owned(), session.to_owned());
        Self::new(move |r| {
            r.worker_followup(&matter, &session, epoch, Some((&conversation, &admission)))
        })
    }
}

impl MatterRead<'_> {
    fn worker_followup(
        &self,
        matter: &str,
        session: &str,
        epoch: u64,
        receiver: Option<(&str, &Value)>,
    ) -> Stored<WorkerFollowup> {
        // Only the initial isolated launch has an original attempt. A resumed
        // execution or an unactivated replacement cannot inherit its identity.
        if epoch != 0
            || session.is_empty()
            || matter.is_empty()
            || self.retired_worker(session, epoch)?
        {
            return Err(E::SessionOwned);
        }
        let (raw, contract, digest, fingerprint): (String,String,String,String) = self.db.query_row(
            "SELECT json_object('writer',w.owner,'generation',w.generation,'bot',m.owner_bot_id,
                'logical',m.logical_conversation_id,'revision',m.revision,'brief',m.brief_revision,
                'operation',p.operation_id,'prepared',p.generation,'attempt',r.attempt_no,
                'run',r.run_id,'runVersion',r.version,'lease',l.fencing_token,
                'plan',c.plan_id,'version',c.version,'resource',x.resource_revision,
                'binding',x.resource_json->'deliveryBinding','digest',r.contract_digest,
                'selection',c.resume_json->'workerRuntimeSelection',
                'conversation',c.resume_json->>'workerConversationId','admission',c.resume_json->'runtimeAdmission',
                'initial',c.resume_json->>'initialAttemptId','execution',c.resume_json->>'executionGeneration',
                'approvalRequired',c.resume_json->'approvalRequired',
                'approval',c.resume_json->>'planApprovalId','phase',c.progress_json->>'phase',
                'gate',c.progress_json->>'approvalId'),
                r.contract_json,r.contract_digest,o.fingerprint
             FROM matters m JOIN authorized_run_slots r USING(scope,matter_id,brief_revision)
             JOIN workspace_writer w ON w.workspace_id=m.scope
             JOIN logical_conversations b ON b.workspace_id=m.scope AND b.bot_id=m.owner_bot_id
               AND b.logical_conversation_id=m.logical_conversation_id
             JOIN worker_plan_heads h USING(run_id) JOIN worker_checkpoints c USING(run_id,plan_id)
             JOIN run_resources x USING(run_id)
             JOIN matter_run_leases l ON l.run_id=r.run_id AND l.matter_id=r.matter_id AND l.follow_up_epoch=r.epoch
             JOIN dispatch_preparations p ON p.scope=r.scope AND p.matter_id=r.matter_id AND p.run_id=r.run_id
               AND p.session_id=r.session_id AND p.epoch=r.epoch AND p.attempt_no=r.attempt_no AND p.brief_revision=r.brief_revision
             JOIN control_operations o ON o.scope=p.scope AND o.principal=p.principal AND o.operation_id=p.operation_id
             WHERE m.scope=?1 AND m.matter_id=?2 AND m.owner_bot_id=(SELECT bot FROM caller)
               AND m.active_run_id=r.run_id AND r.session_id=?3 AND r.epoch=?4 AND r.state='running'
               AND m.status NOT IN ('delivered','cancelled') AND m.revision>0 AND r.version>0 AND c.version>0
               AND w.mode='active' AND w.lease_until>?5 AND l.state='active' AND l.heartbeat_at_ms+l.ttl_ms>?5
               AND x.resource_revision>0 AND x.worktree_cleanup_state IN ('none','live')
               AND p.state='committed' AND p.generation>0 AND o.method='prepare_worker' AND o.state='committed'
               AND o.subject_id=m.matter_id AND o.receipt_json->>'runId'=r.run_id
               AND o.receipt_json->>'contractDigest'=r.contract_digest
               AND c.resume_json->>'parentConversationId'=m.logical_conversation_id
               AND c.resume_json->>'$.workerRuntimeSelection.origin.bot'=m.owner_bot_id
               AND c.resume_json->>'$.workerRuntimeSelection.origin.instance'=c.resume_json->>'$.workerRuntimeSelection.binding.instanceId'
               AND (c.resume_json->>'activeAttemptId' IS NULL OR c.resume_json->>'activeAttemptId'=c.resume_json->>'initialAttemptId' OR c.resume_json->>'continueWorkerConversation'=1)
               AND (c.progress_json->>'attemptId' IS NULL OR c.progress_json->>'attemptId'=coalesce(c.resume_json->>'activeAttemptId',c.resume_json->>'initialAttemptId'))
               AND c.progress_json->>'cancellationRequestedAt' IS NULL
               AND NOT EXISTS(SELECT 1 FROM worker_fences f WHERE f.scope=r.scope AND f.session_id=r.session_id
                   AND f.follow_up_epoch=r.epoch AND (f.fenced OR f.run_id<>r.run_id
                   OR f.generation<>c.resume_json->>'executionGeneration' OR f.attempt_id<>coalesce(c.resume_json->>'activeAttemptId',c.resume_json->>'initialAttemptId')))
               AND c.progress_json->>'supersededBy' IS NULL
               AND NOT EXISTS(SELECT 1 FROM matter_results t WHERE t.run_id=r.run_id)",
            params![self.scope,matter,session,epoch,chrono::Utc::now().timestamp_millis()],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        let mut plan: Value = serde_json::from_str(&raw).map_err(|_| E::Invalid)?;
        let active: Option<String> = self.db.query_row(
            "SELECT resume_json->>'activeAttemptId' FROM worker_checkpoints WHERE run_id=?",
            [session],
            |r| r.get(0),
        )?;
        let next = active.as_ref().is_some_and(|id| plan["initial"] != *id);
        if next {
            let turn = self.turn(session, plan["execution"].as_str().ok_or(E::Invalid)?, true)?;
            if turn["prepare"] != plan["operation"]
                || turn["attempt"] != json!(active)
                || receiver.is_none()
            {
                return Err(E::SessionOwned);
            }
            plan["initial"] = turn["attempt"].clone();
            plan["turn"] = turn;
        }
        match receiver {
            None if plan["admission"].is_null() => {}
            Some((conversation, admission))
                if !conversation.trim().is_empty()
                    && plan["conversation"] == conversation
                    && plan["admission"] == *admission
                    && admission["epoch"] == epoch
                    && admission["generation"] == plan["execution"]
                    && admission["launchRef"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty())
                    && admission["identity"]["runRuntimeKind"] == "peer"
                    && admission["identity"]["runId"] == plan["plan"]
                    && admission["identity"]["runtimeInstanceId"]
                        == plan["selection"]["origin"]["instance"]
                    && admission["identity"]["attemptId"] == plan["initial"] => {}
            _ => return Err(E::SessionOwned),
        }
        let preparation = DispatchPreparation {
            operation: plan["operation"].as_str().ok_or(E::Invalid)?,
            matter,
            session,
            epoch,
            brief_revision: plan["brief"].as_u64().ok_or(E::Invalid)?,
            attempt: plan["attempt"].as_u64().ok_or(E::Invalid)?,
        };
        if hash(contract.as_bytes()) != digest
            || hash(
                json!([self.scope, preparation, null])
                    .to_string()
                    .as_bytes(),
            ) != fingerprint
            || [
                &plan["initial"],
                &plan["execution"],
                &plan["plan"],
                &plan["selection"]["origin"]["root"],
                &plan["selection"]["origin"]["registration"],
            ]
            .iter()
            .any(|v| v.as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(E::SessionOwned);
        }
        let kind = v11::DeliveryTargetKind::MatterRun;
        let head = v11::get_delivery_head(self.db, self.scope, kind, session)
            .map_err(|_| E::Unavailable)?;
        let slot = v11::read_scheduler_slot(self.db, self.scope, kind, session)
            .map_err(|_| E::Unavailable)?;
        if head.as_ref().is_some_and(|h| {
            h.matter_id.as_deref() != Some(matter)
                || h.session_id.as_deref() != Some(session)
                || h.run_id.as_deref() != plan["run"].as_str()
                || h.current_epoch != plan["turn"]["epoch"].as_i64().unwrap_or(0)
                || h.superseded_by_run_id.is_some()
        }) {
            return Err(E::SessionOwned);
        }
        if next {
            plan["prepare"] = plan["operation"].clone();
            plan["operation"] = plan["turn"]["operation"].clone();
        }
        Ok(WorkerFollowup {
            session: session.into(),
            matter: matter.into(),
            epoch,
            plan,
            head,
            slot,
        })
    }
}

impl MatterWrite<'_> {
    pub fn verify_worker_followup(&self, original: &WorkerFollowup) -> Stored<()> {
        let receiver = original.plan["conversation"]
            .as_str()
            .filter(|_| !original.plan["admission"].is_null())
            .map(|id| (id, &original.plan["admission"]));
        if self.fence.is_none()
            || self.worker_followup(
                &original.matter,
                &original.session,
                original.epoch,
                receiver,
            )? != *original
        {
            return Err(E::SessionOwned);
        }
        Ok(())
    }
}
