//! Settle Matter outbox intents from canonical host facts.

use super::*;
use crate::{ProjectError, SessionSupervisor};
use peer_store::{ConversationStore, matter::OutboxIntent};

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

fn run_wait(doc: &Value, human: Option<&Value>, runs: &[Value]) -> Option<Waiting> {
    if unresolved_decision(doc) {
        let decision = &doc["needsYouDecision"];
        return Some(Waiting {
            reason: decision["question"].as_str()?.to_owned(),
            source: WakeSource {
                kind: WakeKind::UserDecision,
                r#ref: decision["requestId"].as_str()?.to_owned(),
            },
        });
    }
    if let Some(human) = human {
        return Some(Waiting {
            reason: "Waiting for a host approval or user input".to_owned(),
            source: WakeSource {
                kind: WakeKind::HostApproval,
                r#ref: human["approvalId"]
                    .as_str()
                    .or_else(|| human["sessionId"].as_str())?
                    .to_owned(),
            },
        });
    }
    let run = runs.iter().find(|run| run["state"] == "waiting")?;
    Some(Waiting {
        reason: "Waiting for the linked Worker to resume".to_owned(),
        source: WakeSource {
            kind: WakeKind::WorkerCoordination,
            r#ref: run["sessionId"].as_str()?.to_owned(),
        },
    })
}

impl MatterService {
    pub(crate) fn execution_admitted(&self, scope: &str, plan: &Value) -> bool {
        let origin = &plan["delegationOrigin"];
        if !origin["matterBriefRevision"].is_number() {
            return true;
        }
        let Some(id) = origin["matterId"].as_str() else {
            return true;
        };
        let Some(session) = origin["sessionId"].as_str() else {
            return false;
        };
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let doc = read.get(id)?;
            require_active(&doc)?;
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
        let at = crate::parse_iso_ms(&now()).unwrap_or_default().to_string();
        if self
            .read(scope, |read| match read {
                Some(read) => Ok(!read.waiting_for("timer", &at)?.is_empty()),
                None => Ok(false),
            })
            .unwrap_or(false)
        {
            return true;
        }
        self.outbox(scope).is_ok_and(|intents| {
            intents.iter().any(|intent| {
                intent.state == "pending" && intent.kind != "memory_delivery_candidate"
                    || intent.kind == "dispatch_run"
                        && matches!(intent.state.as_str(), "dispatched" | "unknown")
                        && self
                            .rejected_initial_dispatch(scope, intent)
                            .unwrap_or(false)
            })
        })
    }

    pub(crate) fn pump(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        main: &str,
    ) -> Result<Vec<Value>> {
        let intents = self.outbox(scope)?;
        let mut changed = Vec::new();
        for intent in &intents {
            match intent.kind.as_str() {
                "dispatch_run" => {
                    if let Some(receipt) = self.reconcile_dispatch(supervisor, scope, intent)? {
                        changed.push(receipt);
                    }
                }
                "stop_run" => {
                    self.stop_runs(supervisor, scope, intent)?;
                }
                "emit_delivery_light_card" if intent.state == "pending" => {
                    // Only the immutable activity link is copied to the chat.
                    // Reading the actual delivery always passes the Matter fence.
                    let at = intent.payload["deliveredAt"].as_str().ok_or_else(invalid)?;
                    ConversationStore::new(&self.home)
                        .append_message_idempotent(
                            main,
                            &json!({"id":format!("matter-delivery-{}",intent.activity_id),
                            "role":"assistant", "kind":"system_card", "card":"matter_delivery",
                            "content":"", "createdAt":at,
                            "matterId":intent.matter_id,"activityId":intent.activity_id,
                            "cards":[{"cardId":format!("matter-delivery-{}",intent.activity_id),
                                "kind":"matter_delivery","matterId":intent.matter_id,
                                "activityId":intent.activity_id}]}),
                            at,
                            None,
                        )
                        .map_err(|_| MatterStoreError::Unavailable)?;
                    self.settle(scope, intent)?;
                }
                "memory_delivery_candidate"
                    if intent.state == "pending"
                        && matches!(self.store_candidate(scope, intent), Ok(true)) =>
                {
                    self.settle(scope, intent)?;
                }
                _ => {}
            }
        }
        changed.extend(self.reconcile_runs(supervisor, scope)?);
        self.reconcile_active_activity(scope)?;
        changed.extend(self.reconcile_coordination(supervisor, scope)?);
        self.reconcile_active_activity(scope)?;
        if self.recover_reported_acceptance(supervisor, scope)? {
            changed.extend(self.reconcile_runs(supervisor, scope)?);
        }
        Ok(changed)
    }

    fn recover_reported_acceptance(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
    ) -> Result<bool> {
        let conversations = ConversationStore::new(&self.home);
        let mut changed = false;
        for plan in supervisor.workspace_matter_plans(scope) {
            let summary = supervisor.summarize(&plan);
            let Some(matter) = plan["delegationOrigin"]["matterId"].as_str() else {
                continue;
            };
            if summary.status != "result_ready"
                || !self.permits_acceptance(supervisor, scope, &plan)
            {
                continue;
            }
            let reported = conversations
                .fold_committed(
                    matter,
                    || false,
                    |reported, row, _| {
                        *reported |= row["kind"] == "agent_reply"
                            && crate::reply::reports_result_revision(
                                &row,
                                &summary.session_id,
                                &summary.updated_at,
                            );
                        Ok(())
                    },
                )
                .map(|(reported, _)| reported)
                .unwrap_or(false);
            if reported
                && supervisor
                    .settle_reported_revision(scope, &summary.session_id, &summary.updated_at, true)
                    .is_ok_and(|decision| decision.accepted_by.is_some())
            {
                changed = true;
            }
        }
        Ok(changed)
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
                        &run,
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
    ) -> Result<()> {
        let (runs, has_unresolved_dispatch) = self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            Ok((
                read.runs(&intent.matter_id, 0, 100, true)?,
                read.has_dispatch_intent(&intent.matter_id)?,
            ))
        })?;
        if runs.is_empty() && !has_unresolved_dispatch {
            self.settle(scope, intent)?;
            return Ok(());
        }
        for run in runs {
            let Some(session) = run["sessionId"].as_str() else {
                continue;
            };
            if matches!(
                run["state"].as_str(),
                Some("queued" | "running" | "waiting" | "blocked")
            ) && supervisor
                .control_session(scope, session, "cancel", "Matter cancelled", true)
                .is_err()
            {
                return Ok(());
            }
        }
        Ok(())
    }

    fn reconcile_runs(&self, supervisor: &SessionSupervisor, scope: &str) -> Result<Vec<Value>> {
        use peer_protocol::runtime_harness::WorkerEvent;

        let mut changes = Vec::new();
        let mut recent_worker_events = None;
        for plan in supervisor.workspace_matter_plans(scope) {
            let origin = &plan["delegationOrigin"];
            let Some(id) = origin["matterId"].as_str() else {
                continue;
            };
            let Some(mode) = origin["matterExecutionMode"].as_str() else {
                continue;
            };
            let Some(revision) = origin["matterBriefRevision"].as_u64() else {
                continue;
            };
            let summary = supervisor.summarize(&plan);
            let epoch = summary.follow_up_epoch.unwrap_or_default();
            let old = self.read(scope, |read| {
                let Some(read) = read else { return Ok(None) };
                match read.run(id, &summary.session_id, epoch) {
                    Ok(row) => Ok(Some(row)),
                    Err(MatterStoreError::NotFound) => Ok(None),
                    Err(error) => Err(error.into()),
                }
            })?;
            let Some(old) = old else { continue };
            let mut run = execution::run_fact(&plan, &summary, mode, revision);
            if matches!(
                run["runtimeIdentity"]["runRuntimeKind"].as_str(),
                Some("codex" | "claude_code" | "acp")
            ) {
                let recent = (run["state"] != "settled" || old["state"] != "settled")
                    .then(|| {
                        recent_worker_events
                            .get_or_insert_with(|| {
                                crate::ProjectInbox::new(&self.home).list_recent(scope, 200)
                            })
                            .as_slice()
                    })
                    .into_iter()
                    .flatten();
                let mut events = Vec::new();
                let mut latest_text = None;
                let mut latest_tool = None;
                for event in recent {
                    let payload = &event["payload"];
                    let worker = &payload["workerEvent"];
                    if payload["runId"] == run["planId"] && payload["attemptId"] == run["attemptId"]
                    {
                        match worker["kind"].as_str() {
                            Some("text") => latest_text = Some(worker),
                            Some("tool") => latest_tool = Some(worker),
                            _ => {}
                        }
                    }
                }
                for (kind, latest) in [("text", latest_text), ("tool", latest_tool)] {
                    let previous = old["workerEvents"].as_array().and_then(|events| {
                        (old["attemptId"] == run["attemptId"])
                            .then(|| events.iter().find(|event| event["kind"] == kind))
                            .flatten()
                    });
                    events.extend(latest.or(previous).cloned());
                }
                if run["state"] == "running"
                    && let Some(approval) = peer_store::ApprovalStore::new(&self.home)
                        .list(Some(scope), None)
                        .map_err(|_| MatterStoreError::Unavailable)?
                        .into_iter()
                        .find(|row| {
                            row["state"] == "open"
                                && row["runtimeWorker"]["runId"] == run["planId"]
                                && row["streamId"] == run["runtimeIdentity"]["attemptId"]
                        })
                {
                    run["state"] = "waiting".into();
                    run["hostStatus"] = "awaiting_approval".into();
                    run["approvalId"] = approval["approvalId"].clone();
                    if let Some(approval_id) = approval["approvalId"].as_str() {
                        events.push(json!(WorkerEvent::Approval { approval_id }));
                    }
                }
                if !events.is_empty() {
                    run["workerEvents"] = json!(events);
                }
            }
            if old["worktreeIdentity"].is_string()
                && old["deliveryBinding"]["worktreePath"] == run["deliveryBinding"]["worktreePath"]
            {
                run["worktreeIdentity"] = old["worktreeIdentity"].clone();
            }
            if run["git"]["isolation"] != "worktree" && old["git"]["isolation"] == "worktree" {
                run["git"] = old["git"].clone();
                run["liveIsolationLost"] = true.into();
            }
            execution::retain_human_timeline_evidence(&mut run);
            let mut comparable = old.clone();
            execution::retain_human_timeline_evidence(&mut comparable);
            if run == comparable {
                // Process refs already on disk are not a new settlement. Rewrite the run quietly.
                if old.get("evidenceRefs") != run.get("evidenceRefs") {
                    self.store.write(scope, |tx| -> Result<()> {
                        tx.link_run(id, &summary.session_id, epoch, &run)?;
                        Ok(())
                    })?;
                }
                continue;
            }
            let operation = format!(
                "run:{}",
                crate::sha256_hex(
                    format!(
                        "{}:{}:{}:{}",
                        summary.session_id, epoch, summary.updated_at, run
                    )
                    .as_bytes()
                )
            );
            let op = Operation {
                scope,
                id: &operation,
                actor: Actor::Host,
                memory_refs: &[],
            };
            let commit = self.mutate(&op, &run, |tx| {
                let mut doc = tx.get(id)?;
                let versions = current_versions(&doc);
                tx.link_run(id, &summary.session_id, epoch, &run)?;
                let accepted = run["acceptance"]["acceptedAt"].is_string()
                    && run["acceptance"] != old["acceptance"];
                let settled = run["state"] == "settled"
                    && (old["state"] != "settled" || run["resultRevision"] != old["resultRevision"]
                        || run["hostStatus"] != old["hostStatus"]);
                let gate_changed = run["state"] != old["state"]
                    && ["waiting", "blocked", "unknown"].contains(&old["state"].as_str().unwrap_or_default());
                let kind = if accepted { "run_accepted" } else if settled { "run_settled" } else { "status_changed" };
                let updated = op.record(tx, &doc, kind, "", run.clone())?;
                let live = tx.runs(id, 0, 100, true)?;
                let human_run = live.iter().find(|run| {
                    matches!(
                        run["hostStatus"].as_str(),
                        Some("waiting_user" | "awaiting_approval")
                    )
                });
                let needs_you = human_run.is_some() || unresolved_decision(&doc);
                doc["otherHumanGate"] = human_run.is_some().into();
                doc["needsYou"] = needs_you.into();
                let progressing = live.iter().any(|run| run["state"] == "running");
                let owned_wait = doc["waiting"]["source"]["kind"]
                    .as_str()
                    .is_some_and(|kind| {
                        matches!(
                            kind,
                            "host_approval" | "worker_coordination" | "user_decision"
                        )
                    });
                if !doc["cancelSettling"].as_bool().unwrap_or_default()
                    && (matches!(doc["status"].as_str(), Some("in_progress" | "pending"))
                        || owned_wait)
                {
                    if progressing {
                        set_state(&mut doc, Status::InProgress, None)?;
                    } else if let Some(wait) = run_wait(&doc, human_run, &live) {
                        set_state(&mut doc, Status::Waiting, Some(&wait))?;
                    } else {
                        set_state(&mut doc, Status::Pending, None)?;
                    }
                }
                if (accepted || settled || gate_changed) && require_active(&doc).is_ok() {
                    tx.enqueue(
                        id,
                        &updated.activity_id,
                        "wake_matter_thread",
                        &json!({
                            "sessionId":summary.session_id, "followUpEpoch":epoch,
                            "status":summary.status,
                            "wakeKind": if accepted { "matter_run_accepted" } else if settled { "session_ended" } else { "matter_run_gate_settled" },
                            "resultRevision":run["resultRevision"],
                            "acceptance":run["acceptance"],
                        }),
                    )?;
                }
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
                Ok(receipt(&doc, &updated))
            })?;
            if !commit.replay {
                changes.push(commit.receipt);
            }
        }
        let pending = self.list(
            scope,
            &ListPage {
                limit: Some(100),
                ..Default::default()
            },
        )?;
        for row in ["needsYou", "active"]
            .into_iter()
            .flat_map(|group| pending[group].as_array().into_iter().flatten())
        {
            if row["cancelSettling"] == true {
                let id = matter_id(row)?;
                if let Some(change) = self.finish_cancellation(scope, id)? {
                    changes.push(change);
                }
            }
        }
        Ok(changes)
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
                || current == Some(target)
            {
                return Ok(false);
            }
            run["hostStatus"] = json!(target);
            tx.link_run(matter_id, session_id, epoch, &run)?;
            Ok(true)
        })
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

    pub(super) fn settle(&self, scope: &str, intent: &OutboxIntent) -> Result<()> {
        self.store.write(scope, |tx| -> Result<()> {
            tx.set_intent_state(intent.id, &intent.state, "settled")?;
            Ok(())
        })
    }

    pub(crate) fn wake_events(&self, scope: &str) -> Result<Vec<Value>> {
        Ok(self.outbox(scope)?.into_iter().filter(|intent| {
            intent.kind == "wake_matter_thread" && intent.state == "pending"
        }).map(|intent| json!({
            "eventId":format!("matter-wake-{}", intent.activity_id),
            "matterOutboxId":intent.id,"targetConversationId":intent.matter_id,
            "kind":intent.payload["wakeKind"].as_str().unwrap_or("matter_updated"),
            "workspaceId":scope, "sessionId":intent.payload["sessionId"],"payload":intent.payload
        })).collect())
    }

    pub(crate) fn reconcile_wake_receipts(
        &self,
        scope: &str,
        target: &str,
        events: &mut Vec<Value>,
    ) -> Result<()> {
        if !events
            .iter()
            .any(|event| event["matterOutboxId"].is_number())
        {
            return Ok(());
        }
        self.safe_item(scope, target)?;
        let conversations = ConversationStore::new(&self.home);
        let event_ids: HashSet<_> = events
            .iter()
            .filter_map(|event| event["eventId"].as_str())
            .collect();
        let (observed, _) = conversations
            .fold_committed(target, HashSet::new, |observed, row, _| {
                observed.extend(
                    row["meta"]["matterWakeEventIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|id| event_ids.contains(id))
                        .map(str::to_owned),
                );
                Ok(())
            })
            .map_err(|_| MatterStoreError::Unavailable)?;
        let completed: Vec<_> = events
            .iter()
            .filter(|event| {
                event["matterOutboxId"].is_number()
                    && event["eventId"]
                        .as_str()
                        .is_some_and(|id| observed.contains(id))
            })
            .cloned()
            .collect();
        self.settle_wakes(scope, &completed)?;
        events.retain(|event| {
            !event["matterOutboxId"].is_number()
                || event["eventId"]
                    .as_str()
                    .is_none_or(|id| !observed.contains(id))
        });
        Ok(())
    }

    pub(crate) fn settle_wakes(&self, scope: &str, events: &[Value]) -> Result<()> {
        let ids: Vec<_> = events
            .iter()
            .filter_map(|event| event["matterOutboxId"].as_i64())
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        self.store.write(scope, |tx| -> Result<()> {
            for id in ids {
                tx.set_intent_state(id, "pending", "settled")?;
            }
            Ok(())
        })
    }
}

impl MatterService {
    pub(crate) fn reconcile_coordination(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
    ) -> Result<Vec<Value>> {
        let rows = supervisor
            .matter_coordination_decisions(scope)
            .map_err(|error| MatterError::Rejected(error.code))?;
        let mut result = Vec::new();
        for row in &rows {
            let Some(id) = row["matterId"].as_str() else {
                continue;
            };
            let Some(request) = row["requestId"].as_str() else {
                continue;
            };
            let Some(revision) = row["revision"].as_u64() else {
                continue;
            };
            let operation = format!("coordination:{request}:{revision}");
            let op = Operation {
                scope,
                id: &operation,
                actor: Actor::Host,
                memory_refs: &[],
            };
            let change = self.store.write(scope, |tx| -> Result<Option<_>> {
                if !tx.has_activity_ref(
                    id,
                    "worker_coordination",
                    "itemId",
                    row["escalationItemId"].as_str().unwrap_or(request),
                )? {
                    return Ok(None);
                }
                let mut doc = tx.get(id)?;
                if require_active(&doc).is_err() {
                    return Ok(None);
                }
                let versions = current_versions(&doc);
                let same = doc["needsYouDecision"]["requestId"] == request;
                let activity = if row["open"] == true {
                    if unresolved_decision(&doc) || same || !row["card"].is_object() {
                        return Ok(None);
                    }
                    let mut card = row["card"].clone();
                    card["linkedCoordinationRequestId"] = request.into();
                    card["coordinationRevision"] = revision.into();
                    card["allowFreeText"] = true.into();
                    card["createdAt"] = row["escalatedAt"].clone();
                    doc["needsYouDecision"] = card.clone();
                    doc["needsYou"] = true.into();
                    if !tx
                        .runs(id, 0, 100, true)?
                        .iter()
                        .any(|run| run["state"] == "running" && run["hostStatus"] != "waiting_user")
                    {
                        let question = card["question"]
                            .as_str()
                            .unwrap_or("Worker needs a user decision");
                        set_state(
                            &mut doc,
                            Status::Waiting,
                            Some(&Waiting {
                                reason: question.to_owned(),
                                source: WakeSource {
                                    kind: WakeKind::UserDecision,
                                    r#ref: request.to_owned(),
                                },
                            }),
                        )?;
                    }
                    op.record(
                        tx,
                        &doc,
                        "decision_asked",
                        card["question"].as_str().unwrap_or_default(),
                        card.clone(),
                    )?
                } else if let Some(receipt_id) = row["receipt"]["receiptId"].as_str()
                    && !tx.has_activity_ref(
                        id,
                        "decision_answered",
                        "answerReceiptId",
                        receipt_id,
                    )?
                    && row["card"].is_object()
                {
                    let mut recovered = row["card"].clone();
                    recovered["linkedCoordinationRequestId"] = json!(request);
                    recovered["coordinationRevision"] = recovered["revision"].clone();
                    recovered["allowFreeText"] = true.into();
                    recovered["createdAt"] = row["escalatedAt"].clone();
                    if !tx.has_activity_ref(id, "decision_asked", "requestId", request)? {
                        op.record(
                            tx,
                            &doc,
                            "decision_asked",
                            recovered["question"].as_str().unwrap_or_default(),
                            recovered.clone(),
                        )?;
                    }
                    let mut payload = if same && unresolved_decision(&doc) {
                        doc["needsYouDecision"].clone()
                    } else {
                        recovered
                    };
                    let receipt = &row["receipt"];
                    let card = &mut payload;
                    card["settledAt"] = receipt["answeredAt"].clone();
                    card["answerOptionId"] = receipt["chosenOption"]["id"].clone();
                    card["answerText"] = receipt["freeText"].clone();
                    card["answerReceiptId"] = receipt["receiptId"].clone();
                    if same && unresolved_decision(&doc) {
                        doc["needsYouDecision"] = payload.clone();
                    }
                    payload["userDecisionReceipt"] = receipt.clone();
                    payload["backfeedState"] = json!("recorded");
                    let answer = receipt["freeText"]
                        .as_str()
                        .or_else(|| receipt["chosenOption"]["label"].as_str())
                        .unwrap_or_default();
                    doc["needsYou"] =
                        Value::Bool(doc["otherHumanGate"] == true || unresolved_decision(&doc));
                    if doc["status"] == "waiting" && doc["waiting"]["source"]["ref"] == request {
                        set_state(&mut doc, Status::Pending, None)?;
                    }
                    op.record(tx, &doc, "decision_answered", answer, payload)?
                } else {
                    return Ok(None);
                };
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
                Ok(Some(receipt(&doc, &activity)))
            });
            match change {
                Ok(Some(change)) => result.push(change),
                Ok(None) | Err(MatterError::Store(MatterStoreError::NotFound)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(result)
    }

    pub fn answer_user_decision(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        operation: &str,
        id: &str,
        versions: impl Into<Option<MatterVersions>>,
        answer: Answer,
    ) -> Result<MatterCommit> {
        validate_key(operation)?;
        let versions = versions.into();
        let fingerprint = answer.fingerprint(id, versions)?;
        let (prior, decision) = self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let doc = read.get(id)?;
            Ok((
                read.replay(operation, &json!(["user", fingerprint]))?,
                doc["needsYouDecision"].clone(),
            ))
        })?;
        if let Some(prior) = prior {
            return Ok(prior);
        }
        if decision["linkedCoordinationRequestId"] != answer.request_id {
            return self.answer_decision(scope, operation, id, versions, answer);
        }
        if answer
            .decision_revision
            .is_some_and(|revision| decision["coordinationRevision"] != revision)
        {
            return Err(MatterError::Rejected("DECISION_CLOSED"));
        }
        let canonical = supervisor
            .matter_coordination_decisions(scope)
            .map_err(|error| MatterError::Rejected(error.code))?;
        let receipt = canonical
            .iter()
            .find(|row| row["matterId"] == id && row["requestId"] == answer.request_id)
            .map(|row| &row["receipt"]);
        let receipt_id = if let Some(receipt) = receipt.filter(|receipt| receipt.is_object()) {
            let same = receipt["inputId"] == operation
                && receipt["chosenOption"]["id"].as_str() == answer.option_id.as_deref()
                && receipt["freeText"].as_str() == answer.text.as_deref().map(str::trim);
            if !same {
                return Err(MatterError::Rejected("DECISION_CLOSED"));
            }
            receipt["receiptId"]
                .as_str()
                .ok_or_else(invalid)?
                .to_owned()
        } else {
            self.read(scope, |read| {
                let doc = read.ok_or(MatterStoreError::NotFound)?.get(id)?;
                if let Some(versions) = versions {
                    MatterWrite::verify(&doc, versions)?;
                }
                require_active(&doc)
            })?;
            let input = peer_protocol::SubmitCoordinationDecision {
                workspace_id: scope.to_owned(),
                request_id: answer.request_id.clone(),
                expected_revision: decision["coordinationRevision"]
                    .as_u64()
                    .ok_or_else(invalid)?,
                chosen_option_id: answer.option_id.clone(),
                free_text: answer.text.clone(),
                action_kind: peer_protocol::CoordinationDecisionAction::Answer,
                actor_ref: "local-user".to_owned(),
                input_id: operation.to_owned(),
            };
            supervisor
                .submit_coordination_decision(input)
                .map_err(|error| MatterError::Rejected(error.code))?
                .receipt_id
        };
        self.reconcile_coordination(supervisor, scope)?;
        let op = Operation {
            scope,
            id: operation,
            actor: Actor::User,
            memory_refs: &[],
        };
        self.mutate(&op, &fingerprint, |tx| {
            let doc = tx.get(id)?;
            Ok(json!({"ok":true,"version":VERSION,"workspaceId":scope,"matterId":id,
                "number":doc["number"],"revision":doc["revision"],"briefRevision":doc["briefRevision"],
                "status":doc["status"], "requestId":answer.request_id,"answerReceiptId":receipt_id,
            }))
        })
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

    pub(crate) fn admit_wake_sources(
        &self,
        scope: &str,
        now_ms: i64,
        events: &[Value],
    ) -> Result<Vec<Value>> {
        let mut changes = self.record_source_wake(scope, "timer", &now_ms.to_string(), None)?;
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
                changes.extend(self.record_source_wake(
                    scope,
                    kind,
                    &format!("{objective}:{watch}"),
                    Some(event),
                )?);
            }
        }
        Ok(changes)
    }

    fn record_source_wake(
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
                    tx.enqueue(id,&activity.activity_id,"wake_matter_thread",&json!({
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
}
