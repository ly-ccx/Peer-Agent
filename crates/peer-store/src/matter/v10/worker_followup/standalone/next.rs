//! Local standalone FinalizeAndAdvance. Only the committing caller obtains
//! the non-cloneable winner. A stored phase is evidence, never a launch.
use super::*;
use v11::{
    DeliveryEngineKind::Peer, DeliveryStatus, DeliveryTargetKind::StandaloneWorker as Target,
    ExecutionSlotPhase as Phase, QueueDrainPolicy::Auto,
};

pub(super) fn snapshot(plan: &Value) -> Stored<String> {
    let mut v = plan.clone();
    v.as_object_mut()
        .ok_or(E::Invalid)?
        .remove("sessionExecution");
    // The publisher owns sessionExecution. The new admission is checked
    // separately against the actual start, generation and Host identity.
    v["delegationOrigin"]
        .as_object_mut()
        .ok_or(E::Invalid)?
        .remove("runtimeAdmission");
    Ok(hash(v.to_string().as_bytes()))
}
fn digest(row: &v11::WorkerDeliveryRow) -> Stored<String> {
    Ok(hash(
        serde_json::to_string(&(&row.body_text, &row.attachments_json))?.as_bytes(),
    ))
}

impl MatterRead<'_> {
    fn running_slot(&self, sid: &str, epoch: i64, turn: Option<&str>) -> Stored<(i64, i64)> {
        let head = v11::get_delivery_head(self.db, self.scope, Target, sid)
            .map_err(|_| E::Unavailable)?
            .ok_or(E::Invalid)?;
        let slot = v11::read_scheduler_slot(self.db, self.scope, Target, sid)
            .map_err(|_| E::Unavailable)?;
        let revision_present=self.db.prepare("SELECT 1 FROM worker_scheduler_slots WHERE scope=? AND target_kind='standalone_worker' AND target_id=? AND state_revision=?")?.exists(params![self.scope,sid,slot.state_revision])?;
        if head.current_epoch != epoch
            || head.state != v11::DeliveryHeadState::Running
            || head.pending_approval
            || head.engine_kind != Peer
            || head.matter_id.is_some()
            || head.run_id.is_some()
            || head.session_id.as_deref() != Some(sid)
            || head.active_turn_id.as_deref() != turn
            || slot.active_turn_id != head.active_turn_id
            || slot.drain_policy != Auto
            || slot.pause_reason.is_some()
            || slot.slot_phase
                != if turn.is_some() {
                    Phase::StreamingOrTools
                } else {
                    Phase::Preparing
                }
            || !revision_present
            || head.superseded_by_run_id.is_some()
            || head.supports_mid_turn_steer
            || head.version <= 0
            || slot.state_revision <= 0
        {
            return Err(E::SessionOwned);
        }
        Ok((head.version, slot.state_revision))
    }
    pub(super) fn check_front(&self, p: &Value) -> Stored<()> {
        let sid = string(p, "session")?;
        let op = string(p, "operation")?;
        let epoch = p["epoch"].as_i64().ok_or(E::Invalid)?;
        let (head, revision) = self.running_slot(sid, epoch, None)?;
        let row = v11::get_delivery_by_id(self.db, op)
            .map_err(|_| E::Unavailable)?
            .ok_or(E::Invalid)?;
        let source = self.checked_question(sid, &row)?;
        let blocked=self.db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=? AND target_kind='standalone_worker'
            AND target_id=? AND delivery_id!=? AND delivery_status NOT IN ('delivered','cancelled')
            AND (delivery_status!='queued' OR priority_rank>? OR (priority_rank=? AND seq<=?))")?
            .exists(params![self.scope,sid,op,row.priority_rank,row.priority_rank,row.seq])?;
        if self.standalone_phase(op, NEXT)? != *p
            || p["delivery"] != op
            || p["head"] != head
            || p["revision"] != revision
            || p["questionDigest"] != digest(&row)?
            || source["plan"] != p["originalPlan"]
            || source["writer"] != p["writer"]
            || row.seq <= 0
            || row.target_epoch != epoch
            || row.version < 2 || p["claimVersion"] != row.version
            || row.acked_turn_id.is_some()
            || row.claim_owner.as_deref() != Some(op)
            || row.delivery_status != DeliveryStatus::Claimed
            || row.claim_lease_until != p["until"].as_i64()
            || row
                .claim_lease_until
                .is_none_or(|v| v <= chrono::Utc::now().timestamp_millis())
            || blocked
        {
            return Err(E::OperationConflict);
        }
        let prior = self
            .opening_record(None, sid, string(p, "prior")?)?
            .ok_or(E::Invalid)?;
        if !prior.local
            || prior.decision.as_deref() != Some("consumed")
            || prior.command["native"] != p["native"]
            || p["issued"] != hash(prior.command.to_string().as_bytes())
        {
            return Err(E::Invalid);
        }
        Ok(())
    }
}

impl MatterStore {
    pub fn finish_standalone_turn<G>(
        &self,
        plan: &Value,
        exit: &StandaloneExit,
        budget: (u64, u64),
        hold: impl FnOnce() -> Option<G>,
    ) -> Stored<Option<(StandaloneWinner, Value)>> {
        let op = string(&exit.0, "operation")?;
        let m = member(plan)?;
        let o = &plan["delegationOrigin"];
        let scope = string(&m, "scope")?;

        if o["phase"] != "running"
            || !o["terminalEvent"].is_null()
            || o["runtimeAdmission"]["generation"] != m["execution"]
            || o["runtimeAdmission"]["identity"]["attemptId"] != m["attempt"]
        {
            return Err(E::Invalid);
        }
        let home = self
            .path
            .parent()
            .and_then(std::path::Path::parent)
            .ok_or(E::Invalid)?;
        let stopped = crate::ConversationStore::new(home)
            .read_conversation_execution(string(o, "workerConversationId")?)
            .map_err(|_| E::Unavailable)?
            .filter(|x| {
                x.engine == "peer-native"
                    && x.permits_new_run()
                    && x.handles.is_empty()
                    && !x.unknown_usage
            })
            .ok_or(E::Unavailable)?;
        let apply = |tx: &MatterWrite<'_>| {
            let sid = string(&m, "session")?;
            let now = chrono::Utc::now().timestamp_millis();
            let prior = tx.opening_record(None, sid, op)?.ok_or(E::Invalid)?;
            let cmd = &prior.command;
            let p = &cmd["source"];
            if *p != exit.0 {
                return Err(E::SessionOwned);
            }
            tx.confirm_start(p)?;
            let (_, _, until) = tx.standalone_authority(p)?;
            if !prior.local
                || prior.decision.as_deref() != Some("consumed")
                || cmd["native"] != json!(stopped.identity)
                || cmd["owner"] != json!(stopped.owner)
                || cmd["admission"] != o["runtimeAdmission"]
                || p["operation"] != op
                || cmd["until"].as_i64().is_none_or(|v| v <= now)
                || !same_member(p, &m)
            {
                return Err(E::SessionOwned);
            }
            let epoch = p["epoch"].as_i64().unwrap_or(0);
            if epoch == 0
                && v11::get_delivery_head(tx.db, scope, Target, sid)
                    .map_err(|_| E::Unavailable)?
                    .is_none()
            {
                if tx.db.prepare("SELECT 1 FROM worker_scheduler_slots WHERE scope=?1 AND target_kind='standalone_worker' AND target_id=?2 UNION ALL SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind='standalone_worker' AND target_id=?2 UNION ALL SELECT 1 FROM control_operations WHERE scope=?1 AND subject_id=?2 AND principal IN ('standalone-next','owner:desktop')")?.exists([scope,sid])? {return Err(E::Invalid)}
                return Ok(None);
            }
            let turn = &stopped.identity.stream_id;
            let (head, revision) = tx.running_slot(sid, epoch, Some(turn))?;
            let history=crate::matter::v10::queue_control::History::at_boundary(tx.db,scope,Target,sid,string(p,"bot")?,epoch)?;
            if epoch > 0 {
                let row = v11::get_delivery_by_id(tx.db, op)
                    .map_err(|_| E::Unavailable)?
                    .ok_or(E::Invalid)?;
                tx.checked_question(sid, &row)?;
                if p["snapshot"] != snapshot(plan)?
                    || p["claimVersion"].as_i64().and_then(|v|v.checked_add(1))!=Some(row.version)
                    || row.delivery_status != DeliveryStatus::Delivered
                    || row.acked_turn_id.as_ref() != Some(turn)
                    || row.target_epoch != epoch
                    || row.seq <= 0
                    || p["questionDigest"] != digest(&row)?
                    || p["head"] != head - 1
                    || !p["revision"].as_i64().and_then(|v|v.checked_add(1)).is_some_and(|base|
                        history.covers(base,revision,head,epoch,turn))
                {
                    return Err(E::OperationConflict);
                }
            }
            if tx.db.prepare("SELECT 1 FROM control_operations c WHERE c.scope=?1 AND c.subject_id=?2 AND c.method='standalone-followup' AND NOT EXISTS
                (SELECT 1 FROM worker_deliveries d WHERE d.scope=c.scope AND d.target_id=c.subject_id AND d.delivery_id=c.operation_id)")?.exists(params![scope,sid])?{return Err(E::Invalid)}
            // Only the initial live receiver admits this queue. Before its
            // first handoff the final admission must still name both versions.
            if epoch == 0 {
                let last:String=tx.db.query_row("SELECT delivery_id FROM worker_deliveries WHERE scope=? AND target_kind='standalone_worker' AND target_id=? ORDER BY seq DESC LIMIT 1",[scope,sid],|r|r.get(0))?;
                let answer = tx.question(sid, &last, None)?;
                if !matches!(answer,Some(peer_protocol::delivery_receipt::FollowupDecision::QueuedForNextTurn{head_version,state_revision,..}) if head_version==head.to_string()
                    && state_revision.parse::<i64>().is_ok_and(|base| history.covers(base,revision,head,epoch,turn)))
                {
                    return Err(E::OperationConflict);
                }
            }
            let next:Option<String>=tx.db.query_row("SELECT delivery_id FROM worker_deliveries WHERE scope=? AND target_kind='standalone_worker' AND target_id=? AND delivery_status='queued' ORDER BY priority_rank DESC,seq ASC LIMIT 1",[scope,sid],|r|r.get(0)).optional()?;
            let Some(id) = next else {
                v11::set_slot_phase(
                    tx.db,
                    scope,
                    Target,
                    sid,
                    Phase::Idle,
                    None,
                    Some(false),
                    Some(Auto),
                    Some(None),
                    None,
                    Peer,
                    false,
                    now,
                )
                .map_err(|_| E::Unavailable)?;
                return Ok(None);
            };
            let row = v11::get_delivery_by_id(tx.db, &id)
                .map_err(|_| E::Unavailable)?
                .ok_or(E::Invalid)?;
            let source = tx.checked_question(sid, &row)?;
            let original = if epoch == 0 {
                hash(plan.to_string().as_bytes())
            } else {
                string(p, "originalPlan")?.to_owned()
            };
            if row.seq <= 0
                || history.version(&row)?!=row.version
                || row.claim_owner.is_some()
                || row.claim_lease_until.is_some()
                || row.acked_turn_id.is_some()
                || source["writer"] != p["writer"]
                || source["plan"] != original
                || budget.0 >= budget.1
                || o["workerTurnsUsed"].as_u64().unwrap_or(0) >= budget.0
                || o["workerTurnLimit"].as_u64().is_some_and(|x| x < budget.1)
            {
                return Err(E::Invalid);
            }
            let mut next = plan.clone();
            let origin = &mut next["delegationOrigin"];
            origin
                .as_object_mut()
                .ok_or(E::Invalid)?
                .remove("runtimeAdmission");
            origin["executionGeneration"] = json!(crate::matter::v10::id());
            origin["activeAttemptId"] = json!(crate::matter::v10::id());
            origin["continueWorkerConversation"] = json!(true);
            origin["workerTurnsUsed"] = json!(budget.0);
            origin["workerTurnLimit"] = json!(budget.1);
            let claimed=tx.db.execute("UPDATE worker_deliveries SET delivery_status='claimed',claim_owner=?1,claim_lease_until=?2,target_epoch=?3,version=version+1,updated_at=?4 WHERE delivery_id=?1 AND version=?5 AND delivery_status='queued' AND claim_owner IS NULL",params![id,until,epoch+1,now,row.version])?;
            let advanced=tx.db.execute("UPDATE worker_delivery_heads SET current_epoch=current_epoch+1 WHERE scope=? AND target_kind='standalone_worker' AND target_id=? AND version=? AND current_epoch=?",params![scope,sid,head,epoch])?;
            let released=tx.db.execute("UPDATE worker_scheduler_slots SET active_turn_id=NULL WHERE scope=? AND target_kind='standalone_worker' AND target_id=? AND state_revision=?",params![scope,sid,revision])?;
            if (claimed, advanced, released) != (1, 1, 1) {
                return Err(E::OperationConflict);
            }
            let prepared = v11::set_slot_phase(
                tx.db,
                scope,
                Target,
                sid,
                Phase::Preparing,
                None,
                Some(false),
                Some(Auto),
                Some(None),
                None,
                Peer,
                false,
                now,
            )
            .map_err(|_| E::Unavailable)?;
            let mut claim = member(&next)?;
            let fields = json!({"writer":p["writer"],"generation":p["generation"],"operation":id,"delivery":id,
                "claimVersion":row.version+1,"epoch":epoch+1,"prior":op,"native":stopped.identity,"issued":hash(cmd.to_string().as_bytes()),
                "head":head+1,"revision":prepared.state_revision,"questionDigest":digest(&row)?,"until":until,
                "originalPlan":original,"snapshot":snapshot(&next)?});
            claim
                .as_object_mut()
                .ok_or(E::Invalid)?
                .extend(fields.as_object().ok_or(E::Invalid)?.clone());
            save(tx, NEXT, &claim, &claim)?;
            tx.check_front(&claim)?;
            Ok(Some((StandaloneWinner(claim), next)))
        };
        self.pinned_command(scope, || hold().ok_or(E::SessionOwned), apply, |_| {})
    }
}
