//! Settle Matter outbox intents from canonical host facts.

use super::*;
use crate::{ProjectError, SessionSupervisor};
#[cfg(test)]
use peer_store::ConversationStore;
use peer_store::matter::{OutboxIntent, RunLeaseExpiry};

#[cfg(test)]
mod delivery_reply;
#[cfg(test)]
mod failure_receipt;
#[cfg(test)]
mod idle_tests;

impl MatterError {
    pub(crate) fn project_error(self) -> ProjectError {
        let code = match self {
            Self::RuntimeRejected(error) => return error,
            Self::ClosingBlocked(blockers) => {
                return ProjectError::new(
                    "MATTER_CLOSING_BLOCKED",
                    json!({"closingBlockers":blockers}).to_string(),
                );
            }
            Self::ArtifactTooLarge {
                field,
                bytes,
                limit,
            } => {
                return ProjectError::new(
                    "matter_artifact_too_large",
                    json!({"recoverable": true, "field": field, "bytes": bytes, "limit": limit})
                        .to_string(),
                );
            }
            Self::Rejected(code) => code,
            Self::Store(MatterStoreError::ErasurePending) => "MATTER_ERASURE_PENDING",
            Self::Store(MatterStoreError::Schema { .. }) => "MATTER_SCHEMA_UNSUPPORTED",
            Self::Store(_) => "MATTER_UNAVAILABLE",
        };
        ProjectError::code(code)
    }
}

fn wake_intent_is_due(intent: &OutboxIntent, now_ms: i64) -> bool {
    if intent.state != "pending" {
        return false;
    }
    let retry = &intent.payload["wakeRetry"];
    if retry["exhausted"].as_bool() == Some(true) || retry["status"].as_str() == Some("exhausted") {
        return false;
    }
    retry["nextAttemptMs"]
        .as_i64()
        .is_none_or(|next_ms| next_ms <= now_ms)
}

fn classify_expired_lease(home: &Path, plan: &Value, meta: &Value) -> RunLeaseExpiry {
    let origin = &plan["delegationOrigin"];
    let external = matches!(
        origin["workerRuntimeSelection"]["binding"]["kind"].as_str(),
        Some("codex" | "claude_code" | "acp")
    );
    let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
    let admission = &origin["runtimeAdmission"];
    let admitted = !admission.is_null() && admission["epoch"].as_u64().is_none_or(|at| at == epoch);
    let external_session = (meta["externalSessionRef"].is_string()
        || meta["externalSessionAlive"] == true)
        && meta["externalSessionEpoch"]
            .as_u64()
            .or_else(|| meta["epoch"].as_u64())
            .is_none_or(|at| at == epoch);
    let mut unstarted = external
        && origin["runtimeOutcome"] != "unknown"
        && !admitted
        && !external_session
        && meta["unknownOutcome"] != true;
    if let Some(host_plan) = crate::host_resource_plan_from_plan(plan) {
        let resources = home.join("project-runtime/execution-resources.sqlite");
        match resources.try_exists() {
            Ok(false) => {}
            Ok(true) => {
                let Ok(store) = peer_store::ExecutionResourceStore::open_existing(home) else {
                    return RunLeaseExpiry::Interrupted;
                };
                let Ok(claims) = store.claims_for(&host_plan) else {
                    return RunLeaseExpiry::Interrupted;
                };
                let Ok(holds_checkout) = store.has_worker_checkout(
                    origin["workspaceId"].as_str().unwrap_or_default(),
                    origin["sessionId"].as_str().unwrap_or_default(),
                ) else {
                    return RunLeaseExpiry::Interrupted;
                };
                unstarted &= claims.is_empty() && !holds_checkout;
                if claims.iter().any(|claim| {
                    claim["state"] == "active"
                        && claim["claimId"]
                            .as_str()
                            .and_then(|id| store.owner_status(id).ok().flatten())
                            .is_none_or(|status| status.live)
                }) {
                    return RunLeaseExpiry::Live;
                }
            }
            Err(_) => return RunLeaseExpiry::Interrupted,
        }
    } else {
        unstarted = false;
    }
    if unstarted {
        RunLeaseExpiry::Unstarted
    } else {
        RunLeaseExpiry::Interrupted
    }
}

#[cfg(test)]
#[test]
fn expiry_classifies_transport_evidence_for_the_current_follow_up_epoch() {
    let home = tempfile::tempdir().unwrap();
    let mut plan = json!({
        "planId":"plan",
        "delegationOrigin":{
            "sessionId":"session","workspaceId":"scope","followUpEpoch":1,
            "workerRuntimeSelection":{"binding":{"kind":"acp"}},
            "runtimeAdmission":{"epoch":0}
        },
    });
    let mut meta = json!({
        "epoch":1,"externalSessionEpoch":0,
        "externalSessionRef":"resumable","externalSessionAlive":false,
    });
    assert_eq!(
        classify_expired_lease(home.path(), &plan, &meta),
        RunLeaseExpiry::Unstarted
    );
    plan["delegationOrigin"]["runtimeAdmission"]["epoch"] = json!(1);
    assert_eq!(
        classify_expired_lease(home.path(), &plan, &meta),
        RunLeaseExpiry::Interrupted
    );
    plan["delegationOrigin"]["runtimeAdmission"] = Value::Null;
    meta["externalSessionEpoch"] = json!(1);
    assert_eq!(
        classify_expired_lease(home.path(), &plan, &meta),
        RunLeaseExpiry::Interrupted
    );
}

impl MatterService {
    pub(crate) fn is_matter_active(&self, scope: &str, matter_id: &str) -> bool {
        self.read(scope, |read| {
            let Some(read) = read else {
                return Ok(false);
            };
            match read.get(matter_id) {
                Ok(doc) => Ok(require_active(&doc).is_ok()),
                Err(MatterStoreError::NotFound) => Ok(false),
                Err(error) => Err(error.into()),
            }
        })
        .unwrap_or(false)
    }

    pub(crate) fn require_active_for_handoff_repair(
        &self,
        scope: &str,
        matter_id: &str,
    ) -> std::result::Result<(), ProjectError> {
        self.read(scope, |read| {
            let Some(read) = read else {
                return Err(MatterError::Rejected("MATTER_NOT_ACTIVE"));
            };
            let doc = match read.get(matter_id) {
                Ok(doc) => doc,
                Err(MatterStoreError::NotFound) => {
                    return Err(MatterError::Rejected("MATTER_NOT_ACTIVE"));
                }
                Err(error) => return Err(error.into()),
            };
            if require_active(&doc).is_err() {
                return Err(MatterError::Rejected("MATTER_NOT_ACTIVE"));
            }
            Ok(())
        })
        .map_err(MatterError::project_error)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_handoff_repair_epoch(
        &self,
        scope: &str,
        matter_id: &str,
        session_id: &str,
        prior_epoch: u64,
        next_epoch: u64,
        brief_revision: u64,
        plan: &Value,
        summary: &crate::WorkSessionSummary,
    ) -> Result<()> {
        self.store.write(scope, |tx| {
            let mut doc = match tx.get(matter_id) {
                Ok(doc) => doc,
                Err(MatterStoreError::NotFound) => {
                    return Err(MatterError::Rejected("MATTER_NOT_ACTIVE"));
                }
                Err(error) => return Err(error.into()),
            };
            if require_active(&doc).is_err() {
                return Err(MatterError::Rejected("MATTER_NOT_ACTIVE"));
            }
            crate::orchestration::workbench::guard_matter(tx, matter_id)?;
            let versions = current_versions(&doc);
            let mut prior_mode = None;
            match tx.run(matter_id, session_id, prior_epoch) {
                Ok(mut previous) => {
                    if previous["state"] == "unknown" {
                        return Err(MatterError::Rejected("RUN_CLOSED"));
                    }
                    prior_mode = previous["executionMode"].as_str().map(str::to_owned);
                    if previous["state"] != "settled" {
                        previous["state"] = json!("settled");
                        previous["endedAt"] = json!(now());
                        tx.link_run(matter_id, session_id, prior_epoch, &previous)?;
                    }
                    tx.release_settled_run_lease(
                        matter_id,
                        session_id,
                        prior_epoch,
                        crate::parse_iso_ms(&now()).unwrap_or_default(),
                    )?;
                }
                Err(MatterStoreError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
            let mode = plan["delegationOrigin"]["matterExecutionMode"]
                .as_str()
                .or(prior_mode.as_deref())
                .unwrap_or("write");
            let mut run = execution::run_fact(plan, summary, mode, brief_revision);
            run["state"] = json!("queued");
            tx.link_run(matter_id, session_id, next_epoch, &run)?;
            let other_live_active = doc["activeRunId"]
                .as_str()
                .filter(|active| *active != session_id)
                .is_some_and(|active| {
                    tx.runs(matter_id, 0, 100, true)
                        .map(|runs| {
                            runs.iter().any(|other| {
                                other["sessionId"] == active
                                    && !(other["sessionId"] == session_id
                                        && other["followUpEpoch"] == next_epoch)
                            })
                        })
                        .unwrap_or(false)
                });
            if !other_live_active {
                activate_run(&mut doc, session_id)?;
            }
            bump(&mut doc, true);
            tx.replace(matter_id, versions, &doc)?;
            Ok(())
        })
    }

    pub(crate) fn execution_admitted(&self, scope: &str, plan: &Value) -> bool {
        let Some((id, _)) = super::bound_matter_ref(plan) else {
            return true;
        };
        let origin = &plan["delegationOrigin"];
        let Some(session) = origin["sessionId"].as_str() else {
            return false;
        };
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            crate::orchestration::workbench::check_plan(read, id, plan)?;
            let doc = read.get(id)?;
            require_active(&doc)?;
            if doc["pendingHandoff"]["phase"] == "stopping_old"
                && doc["pendingHandoff"]["request"]["previous"] == session
            {
                return Ok(false);
            }
            let run = read.run(
                id,
                session,
                origin["followUpEpoch"].as_u64().unwrap_or_default(),
            )?;
            if !matches!(
                run["state"].as_str(),
                Some("queued" | "running" | "waiting")
            ) {
                return Ok(false);
            }
            let mode = run["executionMode"].as_str().unwrap_or_default();
            if mode == "read_only_research" {
                return Ok(true);
            }
            let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
            let admitted = read.runs(id, 0, 100, true)?.into_iter().all(|other| {
                if other["state"] == "blocked"
                    || other["sessionId"] == session && other["followUpEpoch"] == epoch
                    || other["executionMode"] == "read_only_research" && other["state"] != "unknown"
                {
                    return true;
                }
                other["executionMode"] != mode
                    && other["state"] != "unknown"
                    && other["liveIsolationLost"] != true
                    && other["git"]["isolation"] == "worktree"
                    && run["git"]["isolation"] == "worktree"
            });
            Ok(admitted)
        })
        .unwrap_or(false)
    }

    pub(super) fn outbox(&self, scope: &str) -> Result<Vec<OutboxIntent>> {
        self.read(scope, |read| match read {
            Some(read) => Ok(read.outbox(100)?),
            None => Ok(vec![]),
        })
    }

    pub(crate) fn has_work(&self, scope: &str) -> bool {
        let now_ms = crate::parse_iso_ms(&now()).unwrap_or_default();
        self.has_work_at(scope, now_ms)
    }

    pub(crate) fn has_work_at(&self, scope: &str, now_ms: i64) -> bool {
        let at = now_ms.to_string();
        if self
            .read(scope, |read| match read {
                Some(read) => Ok(!read.pending_handoffs()?.is_empty()
                    || !read.waiting_for("timer", &at)?.is_empty()),
                None => Ok(false),
            })
            .unwrap_or(false)
        {
            return true;
        }
        self.outbox(scope).is_ok_and(|intents| {
            intents.iter().any(|intent| {
                if intent.kind == "wake_matter_thread" {
                    wake_intent_is_due(intent, now_ms)
                } else {
                    intent.state == "pending" && intent.kind != "memory_delivery_candidate"
                        || intent.kind == "dispatch_run"
                            && matches!(intent.state.as_str(), "dispatched" | "unknown")
                            && self
                                .rejected_initial_dispatch(scope, intent)
                                .unwrap_or(false)
                }
            })
        })
    }

    pub(crate) fn has_non_candidate_review_work_at(&self, scope: &str, now_ms: i64) -> bool {
        let at = now_ms.to_string();
        if self
            .read(scope, |read| match read {
                Some(read) => Ok(!read.pending_handoffs()?.is_empty()
                    || !read.waiting_for("timer", &at)?.is_empty()),
                None => Ok(false),
            })
            .unwrap_or(false)
        {
            return true;
        }
        self.outbox(scope).is_ok_and(|intents| {
            intents.iter().any(|intent| {
                if intent.kind == "wake_matter_thread" {
                    wake_intent_is_due(intent, now_ms) && !intent_is_candidate_review_wake(intent)
                } else {
                    intent.state == "pending" && intent.kind != "memory_delivery_candidate"
                        || intent.kind == "dispatch_run"
                            && matches!(intent.state.as_str(), "dispatched" | "unknown")
                            && self
                                .rejected_initial_dispatch(scope, intent)
                                .unwrap_or(false)
                }
            })
        })
    }

    pub(crate) fn due_candidate_review_matter_ids(
        &self,
        scope: &str,
        now_ms: i64,
    ) -> Result<Vec<String>> {
        let mut seen = HashSet::new();
        let mut matters = Vec::new();
        for intent in self.outbox(scope)? {
            if intent_is_candidate_review_wake(&intent)
                && wake_intent_is_due(&intent, now_ms)
                && seen.insert(intent.matter_id.clone())
            {
                matters.push(intent.matter_id);
            }
        }
        Ok(matters)
    }

    pub(crate) fn reclaim_expired_runs(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
    ) -> Result<usize> {
        let now_iso = now();
        let now_ms = crate::parse_iso_ms(&now_iso).unwrap_or_default();
        self.reclaim_expired_runs_at(supervisor, scope, now_ms, &now_iso)
    }

    pub(crate) fn reclaim_expired_runs_at(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        now_ms: i64,
        ended_at: &str,
    ) -> Result<usize> {
        if !self
            .home
            .join(peer_store::matter::MATTER_DATABASE)
            .is_file()
        {
            return Ok(0);
        }
        let _transition = supervisor.transition_lock_for_matter()?;
        let mut episodes = std::collections::HashMap::new();
        let reclaimed = self.store.reclaim_expired_run_leases_with_filter(
            Some(scope),
            now_ms,
            ended_at,
            |lease| {
                let Some(plan) = supervisor.find_plan_by_session(scope, &lease.run_id) else {
                    return RunLeaseExpiry::Interrupted;
                };
                if plan["delegationOrigin"]["followUpEpoch"]
                    .as_u64()
                    .unwrap_or_default()
                    != lease.follow_up_epoch
                {
                    return RunLeaseExpiry::Unstarted;
                }
                if plan["delegationOrigin"]["phase"] != "running" {
                    return RunLeaseExpiry::Unstarted;
                }
                let expiry = classify_expired_lease(
                    &self.home,
                    &plan,
                    &self.meta(&lease.matter_id, &lease.run_id),
                );
                episodes.insert(lease.run_id.clone(), (plan, expiry));
                expiry
            },
        )?;
        for lease in &reclaimed {
            if let Some((plan, expiry)) = episodes.remove(&lease.run_id) {
                supervisor
                    .settle_expired_matter_lease(plan, expiry)
                    .map_err(MatterError::RuntimeRejected)?;
            }
        }
        Ok(reclaimed.len())
    }

    /// Only control intents may execute here. Worker outcomes enter through
    /// the supervisor's receipt transaction, never through plan enumeration.
    pub(crate) fn reconcile_controls(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
    ) -> Result<Vec<Value>> {
        let mut changed = self.resume_handoffs(supervisor, scope)?;
        for intent in self.outbox(scope)? {
            match intent.kind.as_str() {
                "dispatch_run" => {
                    if let Some(receipt) = self.reconcile_dispatch(supervisor, scope, &intent)? {
                        changed.push(receipt);
                    }
                }
                "stop_run" => {
                    self.stop_runs(supervisor, scope, &intent)?;
                    if let Some(change) = self.finish_cancellation(scope, &intent.matter_id)? {
                        changed.push(change);
                    }
                }
                _ => return Err(MatterError::Rejected("UNKNOWN_CONTROL_OPERATION")),
            }
        }
        Ok(changed)
    }

    #[cfg(test)]
    pub(crate) fn pump(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        _main: &str,
    ) -> Result<Vec<Value>> {
        self.reconcile_controls(supervisor, scope)
    }

    fn rejected_initial_dispatch(&self, scope: &str, intent: &OutboxIntent) -> Result<bool> {
        self.read(scope, |read| {
            let doc = read
                .ok_or(MatterStoreError::NotFound)?
                .get(&intent.matter_id)?;
            Ok(execution::rejected_initial_dispatch(&doc, &intent.payload))
        })
    }

    fn reconcile_dispatch(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        intent: &OutboxIntent,
    ) -> Result<Option<Value>> {
        if intent.state == "pending" {
            // Pending means the effect was never admitted. Do not replay a write
            // from a prior cognition turn. That turn's operation keeps its identity.
            self.settle(scope, intent)?;
            return Ok(None);
        }
        let Some(operation) = intent.payload["operationId"].as_str() else {
            return Ok(None);
        };
        for plan in supervisor.workspace_matter_plans(scope) {
            let origin = &plan["delegationOrigin"];
            if origin["matterId"] == intent.matter_id
                && origin["matterDispatchOperation"] == operation
            {
                let summary = supervisor.summarize(&plan);
                let run = execution::run_fact(
                    &plan,
                    &summary,
                    intent.payload["executionMode"]
                        .as_str()
                        .ok_or_else(invalid)?,
                    intent.payload["briefRevision"]
                        .as_u64()
                        .ok_or_else(invalid)?,
                );
                return self
                    .finish_dispatch(
                        scope,
                        operation,
                        &intent.matter_id,
                        intent.id,
                        &intent.activity_id,
                        (&plan, &run),
                    )
                    .map(|commit| Some(commit.receipt));
            }
        }
        // Older builds reserved new runs before applying the criterion limit.
        // Keep unknown effects fenced unless the frozen brief proves this call
        // could not have reached the supervisor and there is no matching plan.
        if self.rejected_initial_dispatch(scope, intent)? {
            return self.settle_rejected_dispatch(scope, operation, intent);
        }
        if intent.state == "dispatched" {
            self.store.write(scope, |tx| -> Result<()> {
                tx.set_intent_state(intent.id, "dispatched", "unknown")?;
                Ok(())
            })?;
        }
        Ok(None)
    }

    fn settle_rejected_dispatch(
        &self,
        scope: &str,
        operation: &str,
        intent: &OutboxIntent,
    ) -> Result<Option<Value>> {
        self.store.write(scope, |tx| {
            let id = &intent.matter_id;
            let mut doc = tx.get(id)?;
            if !execution::rejected_initial_dispatch(&doc, &intent.payload)
                || !tx.set_intent_state(intent.id, &intent.state, "settled")?
            {
                return Ok(None);
            }
            let versions = current_versions(&doc);
            let op = Operation { scope, id: operation, actor: Actor::Host, memory_refs: &[] };
            let activity = op.record(tx, &doc, "run_dispatched", "", json!({
                "state":"rejected", "code":"EXECUTION_CRITERIA_LIMIT", "reservationActivityId":intent.activity_id,
            }))?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            let mut result = receipt(&doc, &activity);
            result["rejection"] = json!("EXECUTION_CRITERIA_LIMIT");
            tx.replace_operation_receipt(operation, id, &result)?;
            Ok(Some(result))
        })
    }

    fn stop_runs(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        intent: &OutboxIntent,
    ) -> Result<bool> {
        let (runs, has_unresolved_dispatch) = self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            Ok((
                read.runs(&intent.matter_id, 0, 100, true)?,
                read.has_dispatch_intent(&intent.matter_id)?,
            ))
        })?;
        if runs.is_empty() && !has_unresolved_dispatch {
            // Clearing the stop intent releases the final cancellation fence.
            self.settle(scope, intent)?;
            return Ok(true);
        }
        let mut changed = false;
        for run in runs {
            let Some(session) = run["sessionId"].as_str() else {
                continue;
            };
            if matches!(
                run["state"].as_str(),
                Some("queued" | "running" | "waiting" | "blocked")
            ) {
                if supervisor
                    .control_session(scope, session, "cancel", "Matter cancelled", true)
                    .is_err()
                {
                    break;
                }
                changed = true;
            }
        }
        Ok(changed)
    }

    pub(crate) fn sync_run_verification_status(&self, scope: &str, plan: &Value) -> Result<bool> {
        let origin = &plan["delegationOrigin"];
        let Some(matter_id) = origin["matterId"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        let Some(session_id) = origin["sessionId"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
        let target = if execution::plan_verification_failed(plan) {
            Some("verification_failed")
        } else if plan["verificationReport"]["passed"].as_bool() == Some(true) {
            Some("result_ready")
        } else {
            None
        };
        let Some(target) = target else {
            return Ok(false);
        };
        self.store.write(scope, |tx| -> Result<bool> {
            let mut run = match tx.run(matter_id, session_id, epoch) {
                Ok(run) => run,
                Err(MatterStoreError::NotFound) => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            let current = run["hostStatus"].as_str();
            if !matches!(current, Some("result_ready" | "verification_failed"))
                || (current == Some(target) && run["verificationV2"] == plan["verificationV2"])
            {
                return Ok(false);
            }
            run["verificationV2"] = plan["verificationV2"].clone();
            run["hostStatus"] = json!(target);
            tx.link_run(matter_id, session_id, epoch, &run)?;
            Ok(true)
        })
    }

    pub(crate) fn notify_verification_timeout(&self, scope: &str, plan: &Value) -> Result<bool> {
        let origin = &plan["delegationOrigin"];
        let Some(matter_id) = origin["matterId"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        let Some(session_id) = origin["sessionId"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
        let verifier_run_id = plan["runner"]["verifierRuns"]
            .as_array()
            .and_then(|runs| runs.last())
            .and_then(|run| run["verifierRunId"].as_str())
            .unwrap_or("timeout");
        let operation = format!("verification-timeout:{session_id}:{epoch}:{verifier_run_id}");
        let op = Operation {
            scope,
            id: &operation,
            actor: Actor::Host,
            memory_refs: &[],
        };
        let commit = self.mutate(
            &op,
            &json!([matter_id, session_id, epoch, verifier_run_id]),
            |tx| {
                let mut doc = tx.get(matter_id)?;
                let versions = current_versions(&doc);
                if let Ok(mut run) = tx.run(matter_id, session_id, epoch) {
                    run["hostStatus"] = json!("verification_failed");
                    if run["endedAt"].is_null() {
                        run["endedAt"] = plan["updatedAt"].clone();
                    }
                    tx.link_run(matter_id, session_id, epoch, &run)?;
                }
                let payload = json!({
                    "sessionId": session_id,
                    "followUpEpoch": epoch,
                    "status": "verification_failed",
                    "error": "verifier_timeout",
                    "recommendedNextAction": "reverify_or_confirm_manually",
                    "verificationReport": plan["verificationReport"],
                });
                let activity = op.record(tx, &doc, "status_changed", "", payload.clone())?;
                if require_active(&doc).is_ok() {
                    tx.notify_task(
                        matter_id,
                        &activity.activity_id,
                        &json!({
                            "sessionId": session_id,
                            "followUpEpoch": epoch,
                            "status": "verification_failed",
                            "wakeKind": "verification_timeout",
                            "error": "verifier_timeout",
                            "recommendedNextAction": "reverify_or_confirm_manually",
                        }),
                    )?;
                }
                bump(&mut doc, true);
                tx.replace(matter_id, versions, &doc)?;
                Ok(receipt(&doc, &activity))
            },
        )?;
        Ok(!commit.replay)
    }

    pub(super) fn finish_cancellation(&self, scope: &str, id: &str) -> Result<Option<Value>> {
        let operation = format!("cancel-settled:{id}");
        let op = Operation {
            scope,
            id: &operation,
            actor: Actor::Host,
            memory_refs: &[],
        };
        self.store.write(scope, |tx| {
            let mut doc = tx.get(id)?;
            if doc["cancelSettling"] != true || tx.has_unsettled_execution(id)? {
                return Ok(None);
            }
            let versions = current_versions(&doc);
            finalize_cancel(&mut doc)?;
            let activity = op.record(tx, &doc, "cancelled", "", json!({"cancelSettled":true}))?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            Ok(Some(receipt(&doc, &activity)))
        })
    }

    #[cfg(test)]
    pub(super) fn delivery_target_owned(
        &self,
        scope: &str,
        main: &str,
        target: &str,
        conversations: &ConversationStore,
    ) -> Result<bool> {
        if target == main {
            return Ok(true);
        }
        let target_meta = conversations
            .read_metadata(target)
            .map_err(|_| MatterStoreError::Unavailable)?
            .metadata;
        Ok(crate::BotProfileStore::new(&self.home)
            .read(scope)
            .as_ref()
            .zip(target_meta.as_ref())
            .is_some_and(|(profile, meta)| {
                crate::runtime_binding::direct_conversation_owned(profile, target, meta)
            }))
    }

    pub(super) fn settle(&self, scope: &str, intent: &OutboxIntent) -> Result<()> {
        self.store.write(scope, |tx| -> Result<()> {
            tx.set_intent_state(intent.id, &intent.state, "settled")?;
            Ok(())
        })
    }

    #[cfg(test)]
    pub(crate) fn wake_events(&self, scope: &str) -> Result<Vec<Value>> {
        let now_ms = crate::parse_iso_ms(&now()).unwrap_or_default();
        self.wake_events_at(scope, now_ms)
    }

    pub(crate) fn wake_events_at(&self, scope: &str, now_ms: i64) -> Result<Vec<Value>> {
        Ok(self.outbox(scope)?.into_iter().filter(|intent| {
            intent.kind == "wake_matter_thread" && wake_intent_is_due(intent, now_ms)
        }).map(|intent| json!({
            "eventId":format!("matter-wake-{}", intent.activity_id),
            "matterOutboxId":intent.id,"targetConversationId":intent.matter_id,
            "kind":intent.payload["wakeKind"].as_str().unwrap_or("matter_updated"),
            "workspaceId":scope, "sessionId":intent.payload["sessionId"],"payload":intent.payload
        })).collect())
    }

    pub fn record_wake_failure(
        &self,
        scope: &str,
        events: &[Value],
        now_ms: i64,
        reason: &str,
    ) -> Result<usize> {
        self.record_turn_failure(scope, events, now_ms, reason, None)
            .map(|rows| rows.len())
    }
    pub(crate) fn record_turn_failure(
        &self,
        scope: &str,
        events: &[Value],
        now_ms: i64,
        reason: &str,
        turn: Option<&str>,
    ) -> Result<Vec<(String, u64)>> {
        let ids: Vec<i64> = events
            .iter()
            .filter_map(|event| event["matterOutboxId"].as_i64())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .store
            .record_wake_outbox_failure(scope, &ids, now_ms, reason, turn)?)
    }

    #[cfg(test)]
    pub(crate) fn settle_wakes(&self, scope: &str, events: &[Value]) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        self.store.write(scope, |tx| -> Result<()> {
            for event in events {
                if let Some(id) = event["matterOutboxId"].as_i64() {
                    if event["settlementReason"] == "superseded" {
                        tx.settle_superseded_wake(id)?;
                    } else {
                        tx.set_intent_state(id, "pending", "settled")?;
                    }
                }
            }
            Ok(())
        })
    }
}

fn intent_is_candidate_review_wake(intent: &OutboxIntent) -> bool {
    intent.kind == "wake_matter_thread"
        && intent.payload["status"] == "result_ready"
        && intent.payload["resultRevision"].is_string()
}

pub(crate) fn is_candidate_review_wake(event: &Value) -> bool {
    event["matterOutboxId"].is_number()
        && event["payload"]["status"] == "result_ready"
        && event["payload"]["resultRevision"].is_string()
}

impl MatterService {
    pub fn answer_user_decision(
        &self,
        _supervisor: &SessionSupervisor,
        scope: &str,
        operation: &str,
        id: &str,
        versions: impl Into<Option<MatterVersions>>,
        answer: Answer,
    ) -> Result<MatterCommit> {
        self.answer_decision(scope, operation, id, versions, answer)
    }
}

impl MatterService {
    pub(super) fn verify_wake_source(&self, scope: &str, source: &WakeSource) -> Result<()> {
        let known = match source.kind {
            WakeKind::Timer => source
                .r#ref
                .parse::<i64>()
                .is_ok_and(|at| at > crate::parse_iso_ms(&now()).unwrap_or_default()),
            WakeKind::ObjectiveWatch | WakeKind::PrCiWatch => {
                crate::ObjectiveStore::new(&self.home)
                    .list(scope)
                    .is_ok_and(|items| {
                        items
                            .iter()
                            .filter(|item| {
                                item.status == "active" && item.pending_confirmation != Some(true)
                            })
                            .any(|item| {
                                item.watches.iter().any(|watch| {
                                    watch["watchId"].as_str().is_some_and(|watch| {
                                        format!("{}:{watch}", item.objective_id) == source.r#ref
                                    })
                                })
                            })
                    })
            }
            WakeKind::UserDecision => true,
            WakeKind::HostApproval | WakeKind::WorkerCoordination | WakeKind::External => false,
        };
        if known {
            Ok(())
        } else {
            Err(MatterError::Rejected("WAKE_SOURCE_NOT_FOUND"))
        }
    }

    pub(crate) fn admit_wait_signals(
        &self,
        scope: &str,
        now_ms: i64,
        events: &[Value],
    ) -> Result<Vec<Value>> {
        let mut changes = self.record_wait_signal(scope, "timer", &now_ms.to_string(), None)?;
        for event in events {
            if event["kind"] != "objective_signal" || event["workspaceId"] != scope {
                continue;
            }
            let (Some(objective), Some(watch)) =
                (event["objectiveId"].as_str(), event["watchId"].as_str())
            else {
                continue;
            };
            for kind in ["objective_watch", "pr_ci_watch"] {
                changes.extend(self.record_wait_signal(
                    scope,
                    kind,
                    &format!("{objective}:{watch}"),
                    Some(event),
                )?);
            }
        }
        Ok(changes)
    }

    fn record_wait_signal(
        &self,
        scope: &str,
        kind: &str,
        reference: &str,
        event: Option<&Value>,
    ) -> Result<Vec<Value>> {
        let docs = self.read(scope, |read| match read {
            Some(read) => Ok(read.waiting_for(kind, reference)?),
            None => Ok(Vec::new()),
        })?;
        let mut receipts = Vec::new();
        for expected in &docs {
            let id = matter_id(expected)?;
            let due_source = &expected["waiting"]["source"];
            let event_id = event
                .and_then(|event| event["eventId"].as_str())
                .or_else(|| due_source["ref"].as_str())
                .ok_or_else(invalid)?;
            let operation = format!(
                "wake:{}",
                crate::sha256_hex(format!("{id}:{kind}:{event_id}").as_bytes())
            );
            let op = Operation {
                scope,
                id: &operation,
                actor: Actor::Host,
                memory_refs: &[],
            };
            let change =
                self.mutate(&op, &json!([id, due_source, event_id]), |tx| {
                    let mut doc = tx.get(id)?;
                    let versions = current_versions(&doc);
                    if doc["waiting"]["source"] != *due_source || doc["cancelSettling"] == true {
                        return Err(MatterError::Rejected("WAKE_OBSOLETE"));
                    }
                    set_state(&mut doc, Status::Pending, None)?;
                    let activity = op.record(
                        tx,
                        &doc,
                        "status_changed",
                        "",
                        json!({"wakeSource":due_source,"eventId":event_id}),
                    )?;
                    tx.notify_task(id, &activity.activity_id, &json!({
                    "wakeKind":"matter_wait_source","source":due_source,"hostEventId":event_id,
                }))?;
                    bump(&mut doc, true);
                    tx.replace(id, versions, &doc)?;
                    Ok(receipt(&doc, &activity))
                });
            match change {
                Ok(commit) if !commit.replay => receipts.push(commit.receipt),
                Ok(_) | Err(MatterError::Rejected("WAKE_OBSOLETE")) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(receipts)
    }
}

#[cfg(test)]
mod fair_delivery_tests {
    use super::*;

    #[test]
    fn pump_delivers_card_after_120_failed_memory_candidates() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::new(home.path());
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Delivery"))
            .unwrap();
        let scope = &entry.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let at = "2026-12-03T00:00:00Z";
        let conversations = ConversationStore::new(home.path());
        let doc=service.create_user(scope,"create",parse(json!({"title":"Test","goal":"Verify delivery","doneMeans":[{"id":"done","text":"Done"}]})).unwrap()).unwrap();
        let id = doc.receipt["matterId"].as_str().unwrap();
        service
            .store
            .write(scope, |tx| -> Result<()> {
                for n in 0..121 {
                    let key = format!("activity-{n}");
                    tx.activity(
                        id,
                        &mut peer_store::matter::Activity {
                            activity_id: key.clone(),
                            seq: 0,
                            kind: "comment".into(),
                            actor_kind: "host".into(),
                            body: String::new(),
                            payload: json!({}),
                            operation_id: key.clone(),
                            created_at: at.into(),
                        },
                    )?;
                    tx.enqueue(
                        id,
                        &key,
                        if n == 120 {
                            "emit_delivery_light_card"
                        } else {
                            "memory_delivery_candidate"
                        },
                        &json!({"trust":"verified","deliveredAt":at}),
                    )?;
                }
                Ok(())
            })
            .unwrap();
        // A directory in the database slot makes just the memory destination unavailable.
        std::fs::create_dir(home.path().join("project-runtime/memory-governance.sqlite")).unwrap();
        assert!(service.has_work(scope));
        service.pump(host.supervisor(), scope, main).unwrap();
        let history = conversations.read_execution_history(main).unwrap();
        assert_eq!(
            history
                .history
                .messages
                .iter()
                .filter(|row| row["id"] == "matter-delivery-activity-120")
                .count(),
            1
        );
        let db = rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
            .unwrap();
        let pending:i64=db.query_row("SELECT count(*) FROM matter_outbox WHERE kind='memory_delivery_candidate' AND state='pending'",[],|r|r.get(0)).unwrap();
        assert_eq!(pending, 120);
    }

    #[test]
    fn expired_run_lease_reclaims_zombie_running_run_stops_timer_and_wakes_parent() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("LeaseBot"))
            .unwrap();
        let scope = &entry.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "create-lease-matter",
                Brief {
                    title: "Lease expiry recovery".into(),
                    goal: "Ensure crashed worker stops showing Working".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("Recover cleanly".into()),
                },
            )
            .unwrap();
        let matter = matter_id(&opened.receipt).unwrap();
        let session_id = "run-expired-1";
        let plan_id = "plan-expired-1";
        let started_at = "2026-12-10T01:00:00.000Z";
        let plan = json!({
            "planId": plan_id,
            "title": "Worker run",
            "status": "executing",
            "createdAt": started_at,
            "updatedAt": started_at,
            "tasks": [],
            "runner": { "status": "running" },
            "delegationOrigin": {
                "workspaceId": scope,
                "sessionId": session_id,
                "parentConversationId": main,
                "phase": "running",
                "matterId": matter,
                "matterExecutionMode": "write",
                "matterBriefRevision": 1,
                "followUpEpoch": 0,
                "workerRuntimeSelection": {"binding":{"kind":"acp"}},
                "runtimeAdmission": {"epoch":0,"identity":{"runId":plan_id}},
            }
        });
        host.supervisor().save_plan_json(&plan).unwrap();
        let running_run = json!({
            "sessionId": session_id,
            "followUpEpoch": 0,
            "workspaceId": scope,
            "planId": plan_id,
            "role": "worker",
            "executionMode": "write",
            "state": "running",
            "hostStatus": "running",
            "startedAt": started_at,
            "endedAt": null,
            "git": { "isolation": "worktree" },
            "briefRevision": 1,
        });
        service
            .store
            .write(scope, |tx| -> Result<()> {
                let mut doc = tx.get(matter)?;
                let versions = current_versions(&doc);
                set_state(&mut doc, Status::InProgress, None)?;
                doc["activeRunId"] = json!(session_id);
                bump(&mut doc, true);
                tx.replace(matter, versions, &doc)?;
                tx.link_run(matter, session_id, 0, &running_run)?;
                Ok(())
            })
            .unwrap();
        let start_ms = 1_765_328_400_000_i64;
        let lease = service
            .store
            .acquire_run_lease(scope, matter, session_id, start_ms)
            .unwrap();
        assert_eq!(lease.state, "active");

        // Before TTL expires, nothing is reclaimed.
        assert_eq!(
            service
                .reclaim_expired_runs_at(
                    host.supervisor(),
                    scope,
                    start_ms + 30_000,
                    "2026-12-10T01:00:30.000Z",
                )
                .unwrap(),
            0
        );

        // After TTL expires with no live OS process, lease + run + plan exit running and wake parent.
        let ended_at = "2026-12-10T01:02:00.000Z";
        assert_eq!(
            service
                .reclaim_expired_runs_at(host.supervisor(), scope, start_ms + 120_000, ended_at)
                .unwrap(),
            1
        );
        let detail = service.get(scope, matter, &DetailPage::default()).unwrap();
        assert!(
            detail["matter"]["activeRunId"].is_null(),
            "expired run lease must clear stale activeRunId, got {}",
            detail["matter"]["activeRunId"]
        );
        let run = &detail["runs"][0];
        assert_eq!(run["state"], "unknown");
        assert_eq!(run["hostStatus"], "interrupted");
        assert_eq!(run["endedAt"], ended_at);

        let (lifecycle, _) = peer_protocol::project_matter::derive_matter_lifecycle(
            &detail["matter"],
            detail["runs"].as_array().unwrap(),
            &[],
        );
        assert_ne!(
            lifecycle,
            peer_protocol::project_matter::MatterLifecycleState::Working
        );

        let events = service
            .store
            .list_matter_events(scope, matter, 0, 20)
            .unwrap();
        assert!(
            events
                .iter()
                .any(|ev| ev.run_id.as_deref() == Some(session_id) && ev.kind == "progress")
        );

        let wakes = service.wake_events(scope).unwrap();
        assert!(
            wakes
                .iter()
                .any(|ev| ev["kind"] == "worker_lease_expired" && ev["sessionId"] == session_id),
            "expected worker_lease_expired wake, got {wakes:?}"
        );

        // Reconciliation preserves the recorded interruption and timer even
        // though the effects of the interrupted plan are still unknown.
        service.pump(host.supervisor(), scope, main).unwrap();
        let error =
            ProjectError::from(peer_protocol::project_matter::WorkerCheckoutFailure::LeaseChanged);
        assert!(
            !host
                .supervisor()
                .fail_worker_episode(&plan, &error, true)
                .unwrap()
        );
        assert!(
            !host
                .supervisor()
                .fail_worker_session(scope, session_id, &error, true)
                .unwrap()
        );
        service.pump(host.supervisor(), scope, main).unwrap();
        let receipts: Vec<_> = host
            .conversations()
            .read_execution_history(main)
            .unwrap()
            .history
            .messages
            .into_iter()
            .filter(|row| row["card"] == "matter_run_failure")
            .collect();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0]["cards"][0]["transition"], "outcome_unknown");
        let plan = host
            .supervisor()
            .find_plan_by_session(scope, session_id)
            .unwrap();
        assert_eq!(plan["delegationOrigin"]["runtimeOutcome"], "unknown");
        assert_eq!(plan["delegationOrigin"]["phase"], "awaiting_outcome");
        let after_pump = service.get(scope, matter, &DetailPage::default()).unwrap();
        assert_eq!(after_pump["runs"][0]["state"], "unknown");
        assert_eq!(after_pump["runs"][0]["hostStatus"], "interrupted");
        assert_eq!(after_pump["runs"][0]["endedAt"], ended_at);
    }

    #[test]
    fn reconcile_runs_emits_wake_when_running_worker_transitions_to_unknown() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("TransitionBot"))
            .unwrap();
        let scope = &entry.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "create-transition",
                Brief {
                    title: "Abnormal transition wake".into(),
                    goal: "Notify parent when worker crashes into unknown".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("Emit wake_matter_thread".into()),
                },
            )
            .unwrap();
        let matter = matter_id(&opened.receipt).unwrap();
        let session_id = "run-crash-1";
        let plan_id = "plan-crash-1";
        let t0 = "2026-12-10T03:00:00.000Z";
        let t1 = "2026-12-10T03:05:00.000Z";
        let running_run = json!({
            "sessionId": session_id,
            "followUpEpoch": 0,
            "workspaceId": scope,
            "planId": plan_id,
            "role": "worker",
            "executionMode": "write",
            "state": "running",
            "hostStatus": "running",
            "startedAt": t0,
            "endedAt": null,
            "git": { "isolation": "worktree" },
            "briefRevision": 1,
        });
        service
            .store
            .write(scope, |tx| -> Result<()> {
                tx.link_run(matter, session_id, 0, &running_run)?;
                Ok(())
            })
            .unwrap();

        // Plan transitions to awaiting_outcome / unknown.
        let crashed_plan = json!({
            "planId": plan_id,
            "title": "Crashed worker",
            "status": "paused",
            "createdAt": t0,
            "updatedAt": t1,
            "tasks": [],
            "runner": {
                "status": "blocked",
                "blockedReason": "execution_outcome_unknown",
            },
            "delegationOrigin": {
                "workspaceId": scope,
                "sessionId": session_id,
                "parentConversationId": main,
                "phase": "awaiting_outcome",
                "runtimeOutcome": "unknown",
                "matterId": matter,
                "matterExecutionMode": "write",
                "matterBriefRevision": 1,
                "followUpEpoch": 0,
            }
        });
        host.supervisor().save_plan_json(&crashed_plan).unwrap();

        service.pump(host.supervisor(), scope, main).unwrap();
        let detail = service.get(scope, matter, &DetailPage::default()).unwrap();
        assert_eq!(detail["runs"][0]["state"], "unknown");
        assert_eq!(detail["runs"][0]["endedAt"], t1);
        assert_eq!(detail["runs"][0]["failureStage"], "outcome_unknown");
        let history = host.conversations().read_execution_history(main).unwrap();
        let failures: Vec<_> = history
            .history
            .messages
            .iter()
            .filter(|row| row["card"] == "matter_run_failure")
            .collect();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["cards"][0]["transition"], "outcome_unknown");
        let wakes = service.wake_events(scope).unwrap();
        assert!(
            wakes
                .iter()
                .any(|ev| ev["kind"] == "matter_run_interrupted" && ev["sessionId"] == session_id),
            "expected matter_run_interrupted wake, got {wakes:?}"
        );
    }

    #[test]
    fn reconcile_runs_keeps_prior_settlement_across_auto_gc_while_successor_waits() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("GC Bot"))
            .unwrap();
        let scope = &entry.workspace_id;
        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "create",
                Brief {
                    title: "Check".into(),
                    goal: "Check settlement".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("Settlement unchanged".into()),
                },
            )
            .unwrap();
        let matter = matter_id(&opened.receipt).unwrap();
        let ended = "2026-12-15T01:05:10.874Z";
        service.store.write(scope,|tx| -> Result<()> {
            let mut doc = tx.get(matter)?;
            let versions = current_versions(&doc);
            set_state(&mut doc,Status::InProgress,None)?;
            doc["activeRunId"]=json!("run-c");
            bump(&mut doc,true);
            tx.replace(matter,versions,&doc)?;
            for (id,status,phase) in [("run-a","cancelled","cancelled"),("run-b","failed","failed"),("run-c","executing","running")] {
                let mut plan = json!({"planId":format!("plan-{id}"),"title":"Test","status":status,"createdAt":ended,"updatedAt":ended,"tasks":[],
                    "delegationOrigin":{"workspaceId":scope,"sessionId":id,"parentConversationId":profile.agent_conversation_id,
                    "phase":phase,"matterId":matter,"matterExecutionMode":"write","matterBriefRevision":1,"followUpEpoch":0}});
                if id=="run-c" {plan["runner"]=json!({"status":"blocked","blockedReason":"waiting_parent_agent"});}
                let mut run = execution::run_fact(&plan,&host.supervisor().summarize(&plan),"write",1);
                if id=="run-a" {
                    run["git"]["isolation"]="worktree".into();
                    plan["updatedAt"]="2026-12-15T05:43:56.769Z".into();
                    plan["delegationOrigin"]["phase"]="paused".into();
                    plan["worktreeCleanup"]=json!({"status":"cleaned","reason":"auto_gc"});
                }
                host.supervisor().save_plan_json(&plan).unwrap();
                tx.link_run(matter,id,0,&run)?;
            }
            Ok(())
        }).unwrap();
        let before = service.get(scope, matter, &DetailPage::default()).unwrap();
        for _ in 0..2 {
            service
                .reconcile_controls(host.supervisor(), scope)
                .unwrap();
            let after = service.get(scope, matter, &DetailPage::default()).unwrap();
            assert_eq!(after["activities"], before["activities"]);
            assert_eq!(after["matter"]["activeRunId"], "run-c");
            let read = |id| {
                service
                    .read(scope, |reader| Ok(reader.unwrap().run(matter, id, 0)?))
                    .unwrap()
            };
            let prior = read("run-a");
            assert_eq!(prior["endedAt"], ended);
            assert_eq!(prior["liveIsolationLost"], true);
            assert_eq!(
                prior["deliveryBinding"]["worktreeCleanup"]["reason"],
                "auto_gc"
            );
            assert_eq!(read("run-b")["hostStatus"], "failed");
            assert_eq!(read("run-c")["hostStatus"], "waiting_agent");
        }
    }

    #[test]
    fn reconcile_runs_updates_worker_events_quietly_without_status_changed_spam() {
        use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind, WorkerEvent};

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("LiveProgressBot"))
            .unwrap();
        let scope = &entry.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "create-live-progress",
                Brief {
                    title: "Live workerEvents refresh".into(),
                    goal: "Refresh workerEvents quietly without status_changed spam".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("No redundant status_changed activities".into()),
                },
            )
            .unwrap();
        let matter = matter_id(&opened.receipt).unwrap();
        let session_id = "run-live-1";
        let plan_id = "plan-live-1";
        let attempt_id = "attempt-live-1";
        let t0 = "2026-12-13T10:00:00.000Z";
        let t1 = "2026-12-13T10:00:10.000Z";
        let t2 = "2026-12-13T10:00:20.000Z";

        let frozen = RuntimeFrozenIdentity {
            run_runtime_kind: RuntimeKind::Acp,
            runtime_instance_id: "fixture-acp".into(),
            manifest_id: Some("antigravity_acp".into()),
            instance_config_fingerprint: None,
            model_provider_id: None,
            model: Some("gemini-4-neon".into()),
            effort: Some("xhigh".into()),
            profile_revision: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: plan_id.into(),
            turn_id: "turn-1".into(),
            attempt_id: attempt_id.into(),
        };
        let mut plan = json!({
            "planId": plan_id,
            "title": "Live ACP worker",
            "status": "executing",
            "createdAt": t0,
            "updatedAt": t0,
            "tasks": [],
            "runner": { "status": "running" },
            "delegationOrigin": {
                "workspaceId": scope,
                "sessionId": session_id,
                "parentConversationId": main,
                "phase": "running",
                "matterId": matter,
                "matterExecutionMode": "write",
                "matterBriefRevision": 1,
                "followUpEpoch": 0,
                "workerRuntimeSelection": {
                    "manifestId": "antigravity_acp",
                    "binding": { "kind": "acp", "model": "gemini-4-neon", "effort": "xhigh" }
                },
                "runtimeAdmission": {
                    "epoch": 0,
                    "identity": frozen
                }
            }
        });
        host.supervisor().save_plan_json(&plan).unwrap();

        let summary = host.supervisor().summarize(&plan);
        let initial_run = execution::run_fact(&plan, &summary, "write", 1);
        service
            .store
            .write(scope, |tx| -> Result<()> {
                let mut doc = tx.get(matter)?;
                let versions = current_versions(&doc);
                set_state(&mut doc, Status::InProgress, None)?;
                doc["activeRunId"] = json!(session_id);
                bump(&mut doc, true);
                tx.replace(matter, versions, &doc)?;
                tx.link_run(matter, session_id, 0, &initial_run)?;
                Ok(())
            })
            .unwrap();

        let before = service.get(scope, matter, &DetailPage::default()).unwrap();
        let initial_revision = before["matter"]["revision"].as_u64().unwrap();
        let initial_activity_count = before["activities"].as_array().unwrap().len();

        // First live workerEvent + updatedAt refresh.
        let inbox = crate::ProjectInbox::new(home.path());
        inbox
            .append(
                scope,
                &[
                    json!({
                        "eventId": "ev-live-text-1",
                        "kind": "session_progress",
                        "workspaceId": scope,
                        "sessionId": session_id,
                        "at": t1,
                        "payload": {
                            "runId": plan_id,
                            "attemptId": attempt_id,
                            "followUpEpoch": 0,
                            "workerEvent": WorkerEvent::Text { preview: "Inspecting reconcile_runs" }
                        }
                    }),
                    json!({
                        "eventId": "ev-live-tool-1",
                        "kind": "session_progress",
                        "workspaceId": scope,
                        "sessionId": session_id,
                        "at": t1,
                        "payload": {
                            "runId": plan_id,
                            "attemptId": attempt_id,
                            "followUpEpoch": 0,
                            "workerEvent": WorkerEvent::Tool {
                                step_id: "step-1",
                                name: "run_command",
                                state: "running"
                            }
                        }
                    }),
                ],
            )
            .unwrap();
        plan["updatedAt"] = json!(t1);
        host.supervisor().save_plan_json(&plan).unwrap();

        let changes_1 = service.pump(host.supervisor(), scope, main).unwrap();
        assert!(
            changes_1
                .iter()
                .any(|c| c["matterId"] == matter && c["revision"] == initial_revision),
            "expected quiet refresh change notification with unchanged revision, got {changes_1:?}"
        );
        let after_1 = service.get(scope, matter, &DetailPage::default()).unwrap();
        assert_eq!(after_1["matter"]["revision"], initial_revision);
        assert_eq!(
            after_1["activities"].as_array().unwrap().len(),
            initial_activity_count
        );
        assert!(
            !after_1["activities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["kind"] == "status_changed")
        );
        let events_1 = after_1["runs"][0]["workerEvents"].as_array().unwrap();
        assert!(events_1.iter().any(|e| {
            e["kind"] == "tool" && e["name"] == "run_command" && e["state"] == "running"
        }));
        assert!(
            events_1
                .iter()
                .any(|e| { e["kind"] == "text" && e["preview"] == "Inspecting reconcile_runs" })
        );

        // Second live workerEvent + updatedAt refresh.
        inbox
            .append(
                scope,
                &[json!({
                    "eventId": "ev-live-tool-2",
                    "kind": "session_progress",
                    "workspaceId": scope,
                    "sessionId": session_id,
                    "at": t2,
                    "payload": {
                        "runId": plan_id,
                        "attemptId": attempt_id,
                        "followUpEpoch": 0,
                        "workerEvent": WorkerEvent::Tool {
                            step_id: "step-2",
                            name: "edit_file",
                            state: "completed"
                        }
                    }
                })],
            )
            .unwrap();
        plan["updatedAt"] = json!(t2);
        host.supervisor().save_plan_json(&plan).unwrap();

        let changes_2 = service.pump(host.supervisor(), scope, main).unwrap();
        assert!(
            changes_2
                .iter()
                .any(|c| c["matterId"] == matter && c["revision"] == initial_revision),
            "expected second quiet refresh notification, got {changes_2:?}"
        );
        let after_2 = service.get(scope, matter, &DetailPage::default()).unwrap();
        assert_eq!(after_2["matter"]["revision"], initial_revision);
        assert_eq!(
            after_2["activities"].as_array().unwrap().len(),
            initial_activity_count
        );
        let events_2 = after_2["runs"][0]["workerEvents"].as_array().unwrap();
        assert!(events_2.iter().any(|e| {
            e["kind"] == "tool" && e["name"] == "edit_file" && e["state"] == "completed"
        }));

        // Idempotent pump when nothing changed emits no extra notifications.
        let changes_idle = service.pump(host.supervisor(), scope, main).unwrap();
        assert!(
            changes_idle.is_empty(),
            "idle pump should emit no changes, got {changes_idle:?}"
        );
    }

    #[test]
    fn reconcile_runs_records_previous_state_and_host_status_on_real_transition() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("TransitionRecordBot"))
            .unwrap();
        let scope = &entry.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "create-transition-record",
                Brief {
                    title: "Real transition metadata".into(),
                    goal: "Record previousState and from/to on real transitions".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("Record real status transitions".into()),
                },
            )
            .unwrap();
        let matter = matter_id(&opened.receipt).unwrap();
        let session_id = "run-transition-1";
        let plan_id = "plan-transition-1";
        let t0 = "2026-12-13T10:10:00.000Z";
        let t1 = "2026-12-13T10:10:05.000Z";
        let t2 = "2026-12-13T10:10:10.000Z";

        let queued_run = json!({
            "sessionId": session_id,
            "followUpEpoch": 0,
            "workspaceId": scope,
            "planId": plan_id,
            "role": "worker",
            "executionMode": "write",
            "state": "queued",
            "hostStatus": "queued",
            "startedAt": t0,
            "endedAt": null,
            "git": { "isolation": "worktree" },
            "briefRevision": 1,
        });
        service
            .store
            .write(scope, |tx| -> Result<()> {
                tx.link_run(matter, session_id, 0, &queued_run)?;
                Ok(())
            })
            .unwrap();

        // Transition 1: queued -> running.
        let mut plan = json!({
            "planId": plan_id,
            "title": "Transition worker",
            "status": "executing",
            "createdAt": t0,
            "updatedAt": t1,
            "tasks": [],
            "runner": { "status": "running" },
            "delegationOrigin": {
                "workspaceId": scope,
                "sessionId": session_id,
                "parentConversationId": main,
                "phase": "running",
                "matterId": matter,
                "matterExecutionMode": "write",
                "matterBriefRevision": 1,
                "followUpEpoch": 0,
            }
        });
        host.supervisor().save_plan_json(&plan).unwrap();

        service.pump(host.supervisor(), scope, main).unwrap();
        let detail_1 = service.get(scope, matter, &DetailPage::default()).unwrap();
        let status_activities_1: Vec<_> = detail_1["activities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "status_changed")
            .collect();
        assert_eq!(status_activities_1.len(), 1);
        let payload_1 = &status_activities_1[0]["payload"];
        assert_eq!(payload_1["previousState"], "queued");
        assert_eq!(payload_1["previousHostStatus"], "queued");
        assert_eq!(payload_1["from"], "queued");
        assert_eq!(payload_1["to"], "running");
        assert_eq!(payload_1["state"], "running");
        assert!(detail_1["runs"][0].get("previousState").is_none());
        assert!(detail_1["runs"][0].get("from").is_none());

        // Transition 2: running -> verifying (hostStatus transition while state stays running).
        plan["updatedAt"] = json!(t2);
        plan["delegationOrigin"]["phase"] = json!("verifying");
        host.supervisor().save_plan_json(&plan).unwrap();

        service.pump(host.supervisor(), scope, main).unwrap();
        let detail_2 = service.get(scope, matter, &DetailPage::default()).unwrap();
        let status_activities_2: Vec<_> = detail_2["activities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "status_changed")
            .collect();
        assert_eq!(status_activities_2.len(), 2);
        let payload_2 = &status_activities_2[1]["payload"];
        assert_eq!(payload_2["previousState"], "running");
        assert_eq!(payload_2["previousHostStatus"], "running");
        assert_eq!(payload_2["from"], "running");
        assert_eq!(payload_2["to"], "verifying");
        assert_eq!(payload_2["hostStatus"], "verifying");
    }

    #[tokio::test]
    async fn heal_orphaned_handoff_repair_converges_legacy_zombies_and_clears_active_badge() {
        for (mode, pre_stopping) in [
            ("recover_workspace", false),
            ("recover_workspace", true),
            ("pump", false),
            ("pump", true),
            ("promote_queued", false),
            ("promote_queued", true),
        ] {
            let home = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let worktree_dir = home.path().join("retained-worktree");
            std::fs::create_dir_all(&worktree_dir).unwrap();
            std::fs::write(worktree_dir.join("keep.txt"), "preserve worktree").unwrap();

            let host = crate::NativeProjectHost::new(home.path(), "test", Some(2)).unwrap();
            let (entry, profile) = host
                .bind_workspace(workspace.path(), Some("ZombieHealBot"))
                .unwrap();
            let scope = &entry.workspace_id;
            let main = profile.agent_conversation_id.as_deref().unwrap();
            host.ensure_lease(scope).unwrap();

            let service = MatterService::new(home.path());
            let opened = service
                .create_user(
                    scope,
                    "create-zombie-matter",
                    Brief {
                        title: "Delivered matter with zombie repair".into(),
                        goal: "Heal orphaned handoffRepair safely".into(),
                        constraints: vec![],
                        done_means: DoneMeans::Text("Done".into()),
                    },
                )
                .unwrap();
            let matter_id = matter_id(&opened.receipt).unwrap().to_owned();
            let session_id = "sess-zombie-11";
            let plan_id = "plan-zombie-11";
            let generation = "gen-zombie-11";
            service
                .store
                .write(scope, |tx| -> Result<()> {
                    tx.link_run(
                        &matter_id,
                        session_id,
                        0,
                        &json!({
                            "sessionId": session_id,
                            "followUpEpoch": 0,
                            "role": "worker",
                            "executionMode": "write",
                            "state": "settled",
                            "hostStatus": "accepted",
                            "briefRevision": 1,
                        }),
                    )?;
                    let mut doc = tx.get(&matter_id)?;
                    let versions = current_versions(&doc);
                    doc["status"] = json!("delivered");
                    doc["lifecycleState"] = json!("done");
                    bump(&mut doc, true);
                    tx.replace(&matter_id, versions, &doc)?;
                    Ok(())
                })
                .unwrap();
            let doc_before = service
                .store
                .read(scope, |r| r.unwrap().get(&matter_id))
                .unwrap();

            let mut zombie_plan = json!({
                "planId": plan_id,
                "title": "Legacy zombie repair",
                "status": "executing",
                "createdAt": "2026-12-12T00:00:00Z",
                "updatedAt": "2026-12-12T01:00:00Z",
                "tasks": [{"taskId": "repair-1", "title": "Repair", "status": "pending"}],
                "handoffRepair": {
                    "requestedAt": "2026-12-12T01:00:00Z",
                    "targetTip": "abcdef0123456789",
                    "followUpEpoch": 1,
                },
                "deliveryBinding": {
                    "executionIsolation": "worktree",
                    "worktreePath": worktree_dir,
                    "branch": "PeerAgent/task/zombie-11",
                },
                "runner": {
                    "enabled": true,
                    "status": "running",
                    "phase": "orient",
                    "intent": "execute",
                    "turnCount": 0,
                },
                "delegationOrigin": {
                    "workspaceId": scope,
                    "sessionId": session_id,
                    "parentConversationId": main,
                    "matterId": matter_id,
                    "matterBriefRevision": 1,
                    "matterExecutionMode": "write",
                    "phase": "queued",
                    "followUpEpoch": 1,
                    "initialAttemptId": "att-zombie-1",
                    "executionGeneration": generation,
                    "workerTurnsUsed": 0,
                },
            });
            if pre_stopping {
                zombie_plan["delegationOrigin"]["workerAdmissionClosed"] = json!(generation);
                zombie_plan["delegationOrigin"]["cancellation"] = json!({
                    "phase": "stopping",
                    "requestedAt": "2026-12-12T02:00:00Z",
                    "reason": "pre-fix failed stop",
                });
            }
            host.supervisor().save_plan_json(&zombie_plan).unwrap();

            // Before healing: projected as active in current list -> sidebar badge = 1.
            let before_lifecycle =
                crate::session_projection::decide_lifecycle(&zombie_plan, false, false, None, None);
            assert!(
                before_lifecycle.follow_up.in_current_list,
                "{mode}/{pre_stopping}: expected zombie to be in current list before healing"
            );
            let before_bots = host
                .directory()
                .list(&host.supervisor().list_all_bot_sessions());
            let before_bot = before_bots
                .iter()
                .find(|bot| bot.workspace_id == *scope)
                .unwrap();
            assert_eq!(before_bot.active_session_total, 1, "{mode}/{pre_stopping}");

            // Trigger healing through the target recovery / reconciliation seam.
            match mode {
                "recover_workspace" => {
                    let count = host
                        .supervisor()
                        .recover_workspace(scope, &tokio_util::sync::CancellationToken::new(), true)
                        .await
                        .unwrap();
                    assert!(count >= 1, "{mode}/{pre_stopping}");
                }
                "pump" => {
                    service.pump(host.supervisor(), scope, main).unwrap();
                }
                "promote_queued" => {
                    let outcome = host.supervisor().promote_queued(scope, true).unwrap();
                    assert!(
                        outcome.start.is_empty(),
                        "{mode}/{pre_stopping}: {outcome:?}"
                    );
                }
                _ => unreachable!(),
            }

            let healed = host.supervisor().read_plan(plan_id).unwrap();
            assert_eq!(
                healed["status"], "cancelled",
                "{mode}/{pre_stopping}: {healed}"
            );
            assert_eq!(healed["delegationOrigin"]["phase"], "cancelled");
            assert_eq!(
                healed["delegationOrigin"]["cancellation"]["phase"],
                "completed"
            );
            assert_eq!(healed["runner"]["status"], "cancelled");
            assert_eq!(healed["runner"]["enabled"], false);

            // UI projection must show terminal cancelled and sidebar active badge = 0.
            let after_lifecycle =
                crate::session_projection::decide_lifecycle(&healed, false, false, None, None);
            assert_eq!(after_lifecycle.status, "cancelled");
            assert_eq!(after_lifecycle.action_right, "terminal");
            assert!(!after_lifecycle.follow_up.in_current_list);
            let after_bots = host
                .directory()
                .list(&host.supervisor().list_all_bot_sessions());
            let after_bot = after_bots
                .iter()
                .find(|bot| bot.workspace_id == *scope)
                .unwrap();
            assert_eq!(after_bot.active_session_total, 0, "{mode}/{pre_stopping}");

            // Delivered Matter and worktree on disk must remain preserved.
            assert!(worktree_dir.join("keep.txt").is_file());
            let doc_after = service
                .store
                .read(scope, |r| r.unwrap().get(&matter_id))
                .unwrap();
            assert_eq!(doc_after, doc_before);

            // Idempotency: running the seam a second time must not rewrite the healed plan.
            let healed_updated_at = healed["updatedAt"].clone();
            match mode {
                "recover_workspace" => {
                    let count = host
                        .supervisor()
                        .recover_workspace(scope, &tokio_util::sync::CancellationToken::new(), true)
                        .await
                        .unwrap();
                    assert_eq!(count, 0, "{mode}/{pre_stopping}");
                }
                "pump" => {
                    service.pump(host.supervisor(), scope, main).unwrap();
                }
                "promote_queued" => {
                    let _ = host.supervisor().promote_queued(scope, true).unwrap();
                }
                _ => unreachable!(),
            }
            assert_eq!(
                host.supervisor().read_plan(plan_id).unwrap()["updatedAt"],
                healed_updated_at
            );
        }
    }

    #[test]
    fn heal_orphaned_handoff_repair_skips_fenced_and_registered_repairs() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(2)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("SafetyBot"))
            .unwrap();
        let scope = &entry.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        host.ensure_lease(scope).unwrap();

        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "create-safety-matter",
                Brief {
                    title: "Guard safety invariants".into(),
                    goal: "Never heal fenced or registered repairs".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("Safe".into()),
                },
            )
            .unwrap();
        let matter_id = matter_id(&opened.receipt).unwrap().to_owned();

        // 1) Registered repair epoch in matter_runs -> must NOT be healed.
        let registered_plan = json!({
            "planId": "plan-registered",
            "title": "Registered repair",
            "status": "executing",
            "updatedAt": "2026-12-12T01:00:00Z",
            "handoffRepair": {"requestedAt": "2026-12-12T01:00:00Z", "targetTip": "aaa", "followUpEpoch": 1},
            "runner": {"enabled": true, "status": "running", "turnCount": 0},
            "delegationOrigin": {
                "workspaceId": scope, "sessionId": "sess-reg", "parentConversationId": main,
                "matterId": matter_id, "matterBriefRevision": 1, "matterExecutionMode": "write",
                "phase": "queued", "followUpEpoch": 1, "initialAttemptId": "att-reg",
                "executionGeneration": "gen-reg", "workerTurnsUsed": 0,
            },
        });
        host.supervisor().save_plan_json(&registered_plan).unwrap();

        // 2) Unregistered repair epoch WITH an unreconciled SQLite worker fence -> must NOT be healed.
        let fenced_plan = json!({
            "planId": "plan-fenced",
            "title": "Fenced repair",
            "status": "executing",
            "updatedAt": "2026-12-12T01:00:00Z",
            "handoffRepair": {"requestedAt": "2026-12-12T01:00:00Z", "targetTip": "bbb", "followUpEpoch": 1},
            "runner": {"enabled": true, "status": "running", "turnCount": 0},
            "delegationOrigin": {
                "workspaceId": scope, "sessionId": "sess-fenced", "parentConversationId": main,
                "matterId": matter_id, "matterBriefRevision": 1, "matterExecutionMode": "write",
                "phase": "queued", "followUpEpoch": 1, "initialAttemptId": "att-fenced",
                "executionGeneration": "gen-fenced", "workerTurnsUsed": 0,
            },
        });
        host.supervisor().save_plan_json(&fenced_plan).unwrap();

        service
            .store
            .write(scope, |tx| -> Result<()> {
                tx.link_run(
                    &matter_id,
                    "sess-reg",
                    1,
                    &json!({"sessionId":"sess-reg","followUpEpoch":1,"role":"worker","state":"queued","executionMode":"write"}),
                )?;
                tx.transition_worker(
                    &peer_store::matter::worktree_fences::WorkerKey {
                        session_id: "sess-fenced".into(),
                        follow_up_epoch: 1,
                        attempt_id: "att-fenced".into(),
                        run_id: "sess-fenced-1-att-fenced".into(),
                        generation: "gen-fenced".into(),
                        worktree_id: None,
                    },
                    1,
                    peer_store::matter::worktree_fences::Stop::Abandon("active fence"),
                )?;
                Ok(())
            })
            .unwrap();

        service.pump(host.supervisor(), scope, main).unwrap();
        assert_eq!(
            host.supervisor().read_plan("plan-registered").unwrap()["status"],
            "executing"
        );
        assert_eq!(
            host.supervisor().read_plan("plan-fenced").unwrap()["status"],
            "executing"
        );
    }
}

#[cfg(test)]
mod receipt_tests;
