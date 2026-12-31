//! An explicit instruction following a settled worker is one local transaction.
//! The delivery never grants a lease. Only the normal worker preflight can do so.
use super::{DispatchPreparation, WorkerCheckpoint, hash, id};
use crate::matter::{MatterStoreError as E, MatterWrite, v11};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use v11::{
    DeliverySenderKind as Sender, DeliveryTargetKind::MatterRun, ExecutionSlotPhase as Phase,
};

pub(super) mod handoff;
mod proof;
mod receipt;
pub(super) use proof::FailedReport;

#[derive(Debug)]
pub enum Issue {
    Stale,
    Report,
    Delivery,
    Invalid,
    Store(E),
}
type Checked<T> = Result<T, Issue>;
impl From<E> for Issue {
    fn from(e: E) -> Self {
        Self::Store(e)
    }
}
impl From<rusqlite::Error> for Issue {
    fn from(e: rusqlite::Error) -> Self {
        Self::Store(e.into())
    }
}
impl From<serde_json::Error> for Issue {
    fn from(_: serde_json::Error) -> Self {
        Self::Invalid
    }
}
impl From<super::Error> for Issue {
    fn from(_: super::Error) -> Self {
        Self::Store(E::Unavailable)
    }
}

pub struct MatterRedispatch<'a> {
    pub task: peer_protocol::TaskAccess,
    pub delivery: &'a v11::EnqueueDeliveryCmd,
    pub plan: &'a str,
    pub run: &'a str,
    pub epoch: u64,
    pub version: u64,
    pub binding: &'a Value,
    pub selection: &'a Value,
    pub conversation: &'a str,
}
#[derive(Debug)]
pub struct RedispatchReceipt {
    pub epoch: u64,
    pub seq: u64,
    pub run: String,
}

struct Prior {
    revision: u64,
    contract: Value,
    resume: Value,
    resources: Value,
    limit: Option<u64>,
    report_status: String,
}

impl MatterRedispatch<'_> {
    fn prior(&self, tx: &MatterWrite<'_>, matter: &str) -> Checked<Prior> {
        let d = self.delivery;
        let (revision, contract, digest, resume, resources, logical, limit, report_status): (
            u64,
            String,
            String,
            String,
            String,
            String,
            Option<u64>,
            String,
        ) = tx
            .db
            .query_row(
                include_str!("worker_redispatch/prior.sql"),
                params![
                    tx.scope,
                    matter,
                    d.target_id,
                    self.run,
                    self.epoch,
                    self.plan,
                    self.version
                ],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Issue::Stale)?;
        let sender_ok = match d.sender_kind {
            Sender::User => d.sender_ref == "owner",
            Sender::ParentBot => d.sender_ref == format!("bot:{}:{logical}", tx.scope),
            Sender::System => false,
        };
        if !sender_ok || hash(contract.as_bytes()) != digest || tx.has_unreconciled_fence(matter)? {
            return Err(Issue::Stale);
        }
        let resume: Value = serde_json::from_str(&resume)?;
        let resources: Value = serde_json::from_str(&resources)?;
        let contract: Value = serde_json::from_str(&contract)?;
        if !self.task.matches(
            tx.scope,
            self.plan,
            &d.target_id,
            self.epoch.checked_add(1).ok_or(Issue::Invalid)?,
            resources["executionMode"] != "write",
        ) || resources["executionContract"] != contract
            || resources["planId"] != self.plan
            || resources["sessionId"] != d.target_id
            || resources["briefRevision"] != revision
            || resources["deliveryBinding"] != *self.binding
            || resources["state"] != "queued"
            || resume["workerConversationId"] != self.conversation
            || resume["workerRuntimeSelection"] != *self.selection
            || self.selection.get("origin").is_some()
            || self.selection["binding"]["kind"] != d.engine_kind.as_str()
            || !resume["planApprovalId"].is_null()
        {
            return Err(Issue::Stale);
        }
        Ok(Prior {
            revision,
            contract,
            resume,
            resources,
            limit,
            report_status,
        })
    }
}

impl MatterWrite<'_> {
    /// Never call the legacy claim + best-effort plan edit for a terminal worker.
    fn redispatch_matter_worker(&self, cmd: &MatterRedispatch<'_>) -> Checked<RedispatchReceipt> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db)?;
        let d = cmd.delivery;
        let matter = d
            .matter_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or(Issue::Invalid)?;
        if !v11::has_v11_schema(self.db)?
            || d.scope != self.scope
            || d.target_kind != MatterRun
            || d.session_id.as_deref() != Some(&d.target_id)
            || d.target_id.is_empty()
            || d.intent != v11::DeliveryIntent::Followup
            || d.attachments_json != "[]"
            || d.interrupt_requested
            || d.ack_unknown_risk
            || d.delivery_id.trim().is_empty()
            || d.body_text.trim().is_empty()
            || d.body_text.len() > v11::MAX_DELIVERY_BODY_BYTES
        {
            return Err(Issue::Invalid);
        }
        if v11::get_delivery_by_id(self.db, &d.delivery_id)?.is_some() {
            return Err(Issue::Delivery);
        }
        let prior = cmd.prior(self, matter)?;
        let failed = FailedReport::check(self.db, cmd.run, f.now)?;
        if failed.is_none()
            && !matches!(
                prior.report_status.as_str(),
                "completed" | "no_reply" | "failed" | "superseded"
            )
        {
            return Err(Issue::Report);
        }
        let old = proof::Unstarted::check(self.db, cmd, f.now)?;
        let epoch = cmd
            .epoch
            .checked_add(1)
            .filter(|&e| e <= i64::MAX as u64)
            .ok_or(Issue::Invalid)?;
        let operation = format!("worker-input-{}", hash(d.delivery_id.as_bytes()));
        let token = self.prepare_after_report(
            DispatchPreparation {
                operation: &operation,
                matter,
                session: &d.target_id,
                brief_revision: prior.revision,
                epoch,
                attempt: 1,
            },
            failed,
        )?;
        let (resources, checkpoint) = prior.next(cmd, f.now)?;
        let run = self.reserve_prepared_worker(token, &resources, &checkpoint)?;
        if let Some(stale) = old {
            stale.retire(self.db, f.now)?;
        }
        let seq = handoff::reserve(self.db, d, matter, &run, epoch, f.now)?;
        Ok(RedispatchReceipt { epoch, seq, run })
    }
}

impl Prior {
    fn next(self, cmd: &MatterRedispatch<'_>, now: i64) -> Checked<(Value, WorkerCheckpoint)> {
        let mut resume = self.resume;
        let object = resume.as_object_mut().ok_or(Issue::Invalid)?;
        for key in [
            "runtimeAdmission",
            "activeAttemptId",
            "executionAttemptId",
            "pendingSteerSeq",
            "pendingSteerEpoch",
            "followUpDirectHandoff",
            "agentWaitMessageId",
            "matterWaitEventId",
            "workerTurnsUsed",
            "autoRetryCount",
        ] {
            object.remove(key);
        }
        resume["taskAccess"] = json!(cmd.task);
        resume["initialAttemptId"] = json!(id());
        resume["executionGeneration"] = json!(id());
        resume["continueWorkerConversation"] = json!(true);
        resume["followUpPrompt"] = json!(cmd.delivery.body_text);
        resume["followUpDeliveryId"] = json!(cmd.delivery.delivery_id);
        resume["followUpSender"] = json!(cmd.delivery.sender_kind.as_str());
        let stamp = crate::lease::stamp(now).map_err(|_| Issue::Invalid)?;
        let mut progress = json!({"phase":"queued","runner":{"status":"running"},"taskStatus":"pending",
            "workerTurnsUsed":0,"updatedAt":stamp,"evidenceRefs":[]});
        if let Some(limit) = self.limit {
            progress["workerTurnLimit"] = json!(limit);
        }
        let mut resources = self.resources;
        resources["attemptNo"] = json!(1);
        resources["executionContract"] = self.contract;
        resources
            .as_object_mut()
            .ok_or(Issue::Invalid)?
            .remove("runId");
        Ok((
            resources,
            WorkerCheckpoint {
                plan_id: cmd.plan.into(),
                version: 0,
                resume,
                progress,
            },
        ))
    }
}
