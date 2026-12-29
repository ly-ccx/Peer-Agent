//! Closing an observed, stopped initial Peer turn grants no next turn.
//! Keep the original failure verdict, lease release and queue pause indivisible.
use super::*;
use crate::matter::v10::{
    Error, HostTermination, MatterActor, Operation, Result, Run, TerminationKind,
};
use peer_protocol::{
    ConversationExecution, ConversationExecutionPhase,
    delivery_receipt::{FollowupDecision, FollowupKey},
};
use v11::{
    DeliveryEngineKind::Peer, DeliveryHeadState, DeliveryTargetKind::MatterRun, ExecutionSlotPhase,
    QueueDrainPolicy,
};

pub(in crate::matter::v10) struct StoppedOpening<'a> {
    original: WorkerFollowup,
    native: ConversationExecution,
    code: &'a str,
}

impl MatterActor {
    pub fn settle_peer_failure(
        &self,
        op: Operation,
        run: Run,
        receipt: &str,
        proof: HostTermination,
        original: WorkerFollowup,
    ) -> Result<String> {
        // Finish publishes an irreversible stop observation for this stream.
        // Read it before borrowing the Actor. A later replacement cannot
        // inherit the stopped stream, and the queue is rechecked inside settle.
        let stopped = (|| {
            let code = proof.failure_code?;
            if !matches!(proof.kind, TerminationKind::WorkerFailed { .. })
                || proof.session != original.session
                || proof.attempt != 1
                || !matches!(
                    code,
                    "model_stream_incomplete" | "worker_delivery_unconfirmed"
                )
                || original.head.is_none()
            {
                return None;
            }
            let home = self.db_path().parent()?.parent()?;
            let native = crate::ConversationStore::new(home)
                .read_conversation_execution(original.plan["conversation"].as_str()?)
                .ok()??;
            if native.phase != ConversationExecutionPhase::Stopped
                || native.engine != "peer-native"
                || !native.valid()
                || !native.handles.is_empty()
            {
                return None;
            }
            Some(StoppedOpening {
                original,
                native,
                code,
            })
        })();
        self.with_kernel(true, |k| {
            if let Some(stop) = &stopped {
                k.admit(stop.original.plan["bot"].as_str())
                    .map_err(|_| Error::Fenced)?;
            }
            k.record_termination(
                Operation {
                    fence: op.fence,
                    key: receipt,
                },
                run,
                proof,
            )?;
            k.terminate_with_opening(op, run, receipt, proof, stopped)
        })
    }
}

impl StoppedOpening<'_> {
    pub(in crate::matter::v10) fn pause_queue(
        self,
        db: &rusqlite::Connection,
        op: Operation,
        run: Run,
        lease: i64,
    ) -> Result<()> {
        let f = op.fence;
        let read = MatterRead {
            db,
            scope: f.workspace,
            version: 10,
        };
        let original = &self.original;
        let p = &original.plan;
        let Some(head) = &original.head else {
            return Ok(());
        };
        let turn = Some(&self.native.identity.stream_id);
        if run.epoch != 0
            || run.matter != original.matter
            || run.run != original.session
            || !original.matches_claim(run.run, lease)
            || p["runVersion"] != run.version
            || p["attempt"] != 1
            || p["writer"] != f.owner
            || p["generation"] != f.generation
            || head.engine_kind != Peer
            || head.state != DeliveryHeadState::Running
            || head.pending_approval
            || head.active_turn_id.as_ref() != turn
            || original.slot.active_turn_id.as_ref() != turn
            || original.slot.slot_phase != ExecutionSlotPhase::StreamingOrTools
            || original.slot.drain_policy != QueueDrainPolicy::Auto
            || read
                .worker_followup(
                    run.matter,
                    run.run,
                    0,
                    Some((&self.native.identity.conversation_id, &p["admission"])),
                )
                .ok()
                .as_ref()
                != Some(original)
        {
            return Ok(());
        }
        let Some(opening) = read
            .opening(run.matter, p["operation"].as_str().ok_or(Error::Invalid)?)
            .ok()
            .flatten()
        else {
            return Ok(());
        };
        let cmd = &opening.command;
        if !opening.local
            || opening.decision.as_deref() != Some("consumed")
            || cmd["native"] != json!(self.native.identity)
            || cmd["owner"] != json!(self.native.owner)
            || cmd["session"] != original.session
            || cmd["version"] != run.version
            || [
                "run",
                "attempt",
                "bot",
                "writer",
                "generation",
                "lease",
                "execution",
                "admission",
                "plan",
                "prepared",
            ]
            .iter()
            .any(|key| cmd[*key] != p[*key])
            || !original.last_admission_matches(&read)?
        {
            return Ok(());
        }
        // Same non-draining failure transition as FinalizeAndAdvance. Keep
        // the original owner; no claim owner or successor is being issued.
        v11::set_slot_phase(
            db,
            f.workspace,
            MatterRun,
            run.run,
            ExecutionSlotPhase::Idle,
            None,
            Some(false),
            Some(QueueDrainPolicy::PausedAfterFailure),
            Some(Some(self.code)),
            None,
            Peer,
            false,
            f.now,
        )?;
        Ok(())
    }
}

impl WorkerFollowup {
    // The immutable last enqueue, not a newly observed version alone, must
    // account for both busy rows. Any later transition fences this callback.
    pub(super) fn last_admission_matches(&self, read: &MatterRead<'_>) -> Result<bool> {
        use rusqlite::OptionalExtension;
        let head = self.head.as_ref().ok_or(Error::Invalid)?;
        let Some(id) = read
            .db
            .query_row(
                "SELECT d.delivery_id FROM worker_deliveries d JOIN worker_scheduler_slots s
            USING(scope,target_kind,target_id)
            WHERE d.scope=? AND d.target_kind='matter_run' AND d.target_id=? AND d.seq=?-1
              AND s.state_revision=? AND d.sender_ref=? AND d.delivery_status IN ('queued','cancelled')
              AND d.version>0 AND d.claim_owner IS NULL AND d.acked_turn_id IS NULL",
                params![
                    read.scope,
                    self.session,
                    head.next_seq,
                    self.slot.state_revision,
                    v11::FOLLOWUP_OWNER
                ],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(false);
        };
        let key = FollowupKey {
            workspace_id: read.scope.into(),
            registration_id: self.plan["bot"].as_str().ok_or(Error::Invalid)?.into(),
            logical_conversation_id: self.plan["logical"].as_str().ok_or(Error::Invalid)?.into(),
            matter_id: self.matter.clone(),
            run_id: self.session.clone(),
            session_id: self.session.clone(),
            epoch: "0".into(),
            operation_id: id,
        };
        let Some(answer) = read.followup_answer(&key, None).ok().flatten() else {
            return Ok(false);
        };
        let history=crate::matter::v10::queue_control::History::at_boundary(
            read.db,read.scope,MatterRun,&self.session,&key.registration_id,0
        ).map_err(|_|Error::Conflict)?;
        let turn=self.slot.active_turn_id.as_deref().ok_or(Error::Conflict)?;
        Ok(answer.origin.execution_generation == self.plan["execution"]
            && answer.origin.attempt_id == self.plan["initial"]
            && answer.origin.conversation_id == self.plan["conversation"]
            && matches!(answer.decision,FollowupDecision::QueuedForNextTurn{head_version,state_revision,seq,queued,..}
                if head_version==head.version.to_string()
                && seq==(head.next_seq-1).to_string()
                && state_revision.parse::<i64>().is_ok_and(|base|history.covers(base,self.slot.state_revision,head.version,0,turn)
                    && v11::count_queued_for_target(read.db,read.scope,MatterRun,&self.session)
                       .is_ok_and(|n|queued as usize==n+history.removed_after(base)))))
    }
}
