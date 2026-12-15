//! Supervisor bindings, effect materialization, and delivery for ADR 143.
use super::*;
use crate::{BotProfile, CoordinationHub, parse_iso_ms};
use peer_protocol::{
    CoordinationEscalationReason, EscalateWorkerQuestion, MAX_PARENT_QA_ROUNDS,
    ParentNoticePayload, ParentNoticeReceipt, SubmitCoordinationDecision, UserDecisionReceipt,
};
use peer_runtime::{
    capability::CapabilityError,
    parent_coordination::{
        coordination_text,
        journal::{Binding, Command, DispatchSource, NativeGate, NativeGateKind, Transaction},
        validate_coordination_artifact, validate_parent_question,
    },
    providers::ProviderCall,
};

#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct ParentDispatch {
    pub(crate) source: DispatchSource,
    pub(crate) binding: Binding,
    #[serde(skip)]
    pub(crate) anchors: Vec<String>,
    #[serde(skip)]
    pub(crate) input_id: String,
}

#[derive(PartialEq)]
enum CoordinationTarget {
    Ready,
    MissingMatterThread,
}

#[derive(Default)]
struct WakeScan {
    ready: Vec<Value>,
    missing: Vec<Binding>,
}

pub(super) struct WorkerCoordination {
    hub: Arc<CoordinationHub>,
    transitions: Arc<Mutex<()>>,
    lease_epoch: String,
    binding: Binding,
    plan_path: PathBuf,
    home: PathBuf,
    workspace: PathBuf,
}

fn binding(plan: &Value, worker: Option<&str>) -> Result<Binding, ProjectError> {
    let origin = &plan["delegationOrigin"];
    let text = |value: &Value| {
        value
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| ProjectError::code("coordination_binding_invalid"))
    };
    if origin["depth"] != 1 || origin["coordinationBinding"].is_object() {
        return Err(ProjectError::code("coordination_binding_invalid"));
    }
    let binding = Binding {
        workspace_id: text(&origin["workspaceId"])?,
        parent_conversation_id: text(&origin["parentConversationId"])?,
        session_id: text(&origin["sessionId"])?,
        follow_up_epoch: origin["followUpEpoch"].as_u64().unwrap_or(0),
        execution_epoch: text(&origin["executionGeneration"])?,
        goal_revision: origin["goalRevision"].as_u64().unwrap_or(0),
        plan_id: text(&plan["planId"])?,
        worker_conversation_id: worker
            .map(str::to_owned)
            .map(Ok)
            .unwrap_or_else(|| text(&origin["workerConversationId"]))?,
        target_conversation_id: origin["matterThreadConversationId"]
            .as_str()
            .map(str::to_owned),
        matter_id: origin["matterId"].as_str().map(str::to_owned),
    };
    if binding.target_conversation().is_none() {
        return Err(ProjectError::code("coordination_binding_invalid"));
    }
    Ok(binding)
}

#[cfg(test)]
pub(crate) fn fixture_direct_tail(
    home: &std::path::Path,
    scope: &str,
    parent: &str,
) -> &'static str {
    let store = peer_store::ConversationStore::new(home);
    let tail = "handoff-live-tail";
    store
        .create_direct_conversation(
            &peer_store::NewProjectConversation {
                id: Some(tail),
                title: "New direct",
                workspace_id: scope,
                workspace_path: None,
                role: "project_agent",
                mode: "project_agent",
                parent_conversation_id: None,
                created_at: "2026-12-14T00:00:00.000Z",
            },
            parent,
            &peer_protocol::runtime_harness::RuntimeBinding::default(),
            None,
        )
        .unwrap();
    store
        .fixture_edit_metadata(parent, |row| row["handoffDestinationId"] = json!(tail))
        .unwrap();
    tail
}

#[cfg(test)]
pub(crate) fn assert_matter_target(plan: &Value, target: &str) {
    let bound = binding(plan, Some("fixture-worker")).unwrap();
    assert_eq!(bound.target_conversation(), Some(target));
}

fn unobserved(wake: &Value) -> bool {
    let seq = |value: &Value| value.as_str()?.parse::<u64>().ok();
    let Some(current) = seq(&wake["seq"]) else {
        return false;
    };
    current > 0
        && (wake["observedSeq"].is_null()
            || seq(&wake["observedSeq"]).is_some_and(|old| old < current))
}

fn stopped(plan: &Value) -> bool {
    let origin = &plan["delegationOrigin"];
    origin["cancellation"].is_object()
        || origin["takeover"].is_object()
        || origin["supersededBy"].is_string()
        || matches!(
            derive_session_status(plan).as_str(),
            "accepted"
                | "cancelled"
                | "superseded"
                | "stopping"
                | "paused"
                | "result_ready"
                | "failed"
        )
}

fn transaction(binding: Binding, command: Command) -> Transaction {
    let at = now_iso();
    let now_ms = parse_iso_ms(&at).unwrap_or(0);
    Transaction {
        binding,
        at,
        now_ms,
        command,
    }
}

fn stored_binding(row: &Value) -> Result<Binding, ProjectError> {
    serde_json::from_value(row["binding"].clone()).map_err(|_| ProjectError::code("out_of_scope"))
}

impl WorkerCoordination {
    pub(super) fn check_action(&self) -> Result<(), CapabilityError> {
        let _lock = self
            .transitions
            .lock()
            .map_err(|_| CapabilityError("STATE_LOCK_POISONED"))?;
        if !self
            .hub
            .holds_generation(&self.binding.workspace_id, &self.lease_epoch)
        {
            return Err(CapabilityError("LEASE_REQUIRED"));
        }
        let plan: Value = fs::read(&self.plan_path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .ok_or(CapabilityError("coordination_binding_invalid"))?;
        if binding(&plan, None).ok().as_ref() != Some(&self.binding) || stopped(&plan) {
            return Err(CapabilityError("coordination_binding_invalid"));
        }
        if plan["delegationOrigin"]["readOnly"] == true {
            return Ok(());
        }
        if matches!(
            plan["runner"]["blockedReason"].as_str(),
            Some("parent_escalated_decision" | "parent_decision_pending_delivery")
        ) {
            return Err(CapabilityError("parent_escalated_decision"));
        }
        Ok(())
    }

    pub(super) fn notify(
        &self,
        call: &ProviderCall,
        payload: ParentNoticePayload,
    ) -> Result<ParentNoticeReceipt, CapabilityError> {
        let read = || -> Result<ParentNoticeReceipt, ProjectError> {
            let _lock = self
                .transitions
                .lock()
                .map_err(|_| ProjectError::code("STATE_LOCK_POISONED"))?;
            if !self
                .hub
                .holds_generation(&self.binding.workspace_id, &self.lease_epoch)
                || call.conversation_id() != self.binding.worker_conversation_id
            {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            let plan: Value = fs::read(&self.plan_path)
                .ok()
                .and_then(|raw| serde_json::from_slice(&raw).ok())
                .ok_or_else(|| ProjectError::code("coordination_binding_invalid"))?;
            if binding(&plan, None)? != self.binding || stopped(&plan) {
                return Err(ProjectError::code("coordination_binding_invalid"));
            }
            for reference in &payload.artifact_refs {
                validate_coordination_artifact(
                    reference,
                    &self.workspace,
                    &self.home,
                    &self.binding.worker_conversation_id,
                    "local.interaction.notify_parent",
                )
                .map_err(|error| ProjectError::code(error.0))?;
            }
            let receipt = self.hub.commit_parent_coordination(transaction(
                self.binding.clone(),
                Command::Notice {
                    call_id: call.tool_call_id().to_owned(),
                    payload,
                },
            ))?;
            serde_json::from_value(receipt)
                .map_err(|_| ProjectError::code("coordination_receipt_invalid"))
        };
        read().map_err(|error| CapabilityError(error.code))
    }
}

#[derive(Default)]
pub(crate) struct AnswerIdentity<'a> {
    pub request_id: Option<&'a str>,
    pub expected_revision: Option<u64>,
    pub receipt_id: Option<&'a str>,
    pub chosen_option_id: Option<&'a str>,
    pub wake_amend: bool,
}

impl AnswerIdentity<'_> {
    pub(crate) fn explicit(&self) -> bool {
        self.request_id.is_some()
            || self.expected_revision.is_some()
            || self.receipt_id.is_some()
            || self.chosen_option_id.is_some()
    }
}

impl SessionSupervisor {
    pub(crate) fn prepare_parent_dispatch(
        &self,
        workspace: &str,
        parent: &str,
        source: DispatchSource,
    ) -> Result<ParentDispatch, ProjectError> {
        let hub = self.coordination_hub()?;
        if !hub.holds(workspace) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let state = hub.read_state(workspace)?;
        let (bucket, id_field, id) = source.identity();
        let row = &state[bucket][id];
        if row[id_field] != id {
            return Err(ProjectError::code("out_of_scope"));
        }
        let (binding, plan) = self.checked_plan_for_row(workspace, Some(parent), row)?;
        if state["parentCoordination"]["erasedSessions"][&binding.session_id].is_string() {
            return Err(ProjectError::code("coordination_payload_erased"));
        }
        if id_field == "requestId" && (row["status"] != "open" || row["responder"] != "parent") {
            return Err(ProjectError::code("coordination_request_stale"));
        }
        if state["agentRequests"]
            .as_object()
            .into_iter()
            .flatten()
            .any(|(_, row)| {
                row["binding"] == json!(binding)
                    && row["status"] == "open"
                    && row["loopGuardTriggered"] == true
            })
        {
            return Err(ProjectError::code("coordination_loop_guard"));
        }
        self.check_recovery_gates(&plan)?;
        let origin = &plan["delegationOrigin"];
        let anchors = serde_json::from_value(origin["anchorMessageIds"].clone())
            .map_err(|_| ProjectError::code("invalid_anchor"))?;
        Ok(ParentDispatch {
            source,
            binding,
            anchors,
            input_id: origin["inputId"].as_str().unwrap_or_default().to_owned(),
        })
    }

    pub(crate) fn spawn_parent_dispatch(
        &self,
        mut req: SpawnSessionRequest,
        source: DispatchSource,
        handoff: Option<DelegationHandoff>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let _transition = self.transition_lock()?;
        let dispatch =
            self.prepare_parent_dispatch(&req.workspace_id, &req.parent_conversation_id, source)?;
        let previous = self.plan_for_bot(
            &req.workspace_id,
            &req.parent_conversation_id,
            &dispatch.binding.session_id,
        )?;
        if req.supersedes.is_some()
            || (previous["delegationOrigin"]["readOnly"] == true && !req.read_only)
        {
            return Err(ProjectError::code("out_of_scope"));
        }
        coordination_text(&req.title, 60, true).map_err(ProjectError::code)?;
        if peer_runtime::parent_coordination::coordination_payload_sensitive(&json!(req.title)) {
            return Err(ProjectError::code(
                peer_runtime::parent_coordination::SENSITIVE,
            ));
        }
        req.anchor_message_ids = dispatch.anchors.clone();
        req.input_id = dispatch.input_id.clone();
        self.spawn_session_impl(req, None, None, Some(dispatch), None, handoff)
    }

    pub(super) fn finish_parent_dispatch(&self, plan: &mut Value) -> Result<(), ProjectError> {
        let origin = &plan["delegationOrigin"];
        if origin["phase"] != "coordination_dispatch_pending" {
            return Ok(());
        }
        let dispatch: ParentDispatch = serde_json::from_value(origin["parentDispatch"].clone())
            .map_err(|_| ProjectError::code("coordination_dispatch_invalid"))?;
        let session = origin["sessionId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let title = plan["title"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let recorded = self
            .coordination_hub()?
            .commit_parent_coordination(transaction(
                dispatch.binding,
                Command::RecordDispatch {
                    source: dispatch.source,
                    helper_session_id: session.to_owned(),
                    summary: title.to_owned(),
                },
            ));
        if let Err(error) = recorded {
            if error.code != "coordination_payload_erased" {
                return Err(error);
            }
            plan["delegationOrigin"]["phase"] = json!("paused");
            plan["runner"]["blockedReason"] = json!("coordination_payload_erased");
            return self.write_plan(plan);
        }
        plan["delegationOrigin"]["phase"] = if plan["status"] == "awaiting_approval" {
            json!("awaiting_approval")
        } else {
            json!("queued")
        };
        self.write_plan(plan)
    }
    pub(super) fn parent_question_round_limit(&self, workspace: &str) -> u64 {
        self.profiles
            .read(workspace)
            .and_then(|profile| {
                profile
                    .extra
                    .get("maxParentQaRounds")
                    .and_then(Value::as_u64)
            })
            .or_else(|| {
                let raw = fs::read(self.data_home.join("settings.json")).ok()?;
                let settings: Value = serde_json::from_slice(&raw).ok()?;
                settings["projectAgent"]["maxParentQaRounds"].as_u64()
            })
            .filter(|limit| (1..=MAX_PARENT_QA_ROUNDS).contains(limit))
            .unwrap_or(MAX_PARENT_QA_ROUNDS)
    }

    pub(crate) fn with_parent_coordination(mut self, hub: Arc<CoordinationHub>) -> Self {
        self.parent_coordination = Some(hub);
        self
    }

    fn coordination_hub(&self) -> Result<&CoordinationHub, ProjectError> {
        self.parent_coordination
            .as_deref()
            .ok_or_else(|| ProjectError::code("coordination_unavailable"))
    }

    pub(super) fn parent_coordination_worker(
        &self,
        plan: &Value,
        conversation: Option<&str>,
        workspace: &Path,
    ) -> Option<WorkerCoordination> {
        let bound = binding(plan, conversation).ok()?;
        let hub = self.parent_coordination.as_ref()?;
        let lease_epoch = hub.lease_epoch(&bound.workspace_id)?;
        if !hub.holds_generation(&bound.workspace_id, &lease_epoch) {
            return None;
        }
        Some(WorkerCoordination {
            hub: Arc::clone(hub),
            transitions: Arc::clone(&self.transitions),
            lease_epoch,
            plan_path: self.plan_file(&bound.plan_id),
            binding: bound,
            home: self.data_home.clone(),
            workspace: workspace.to_owned(),
        })
    }

    pub(super) fn coordination_stopped_episode(&self, plan: &Value) -> Option<&'static str> {
        let reason = plan["runner"]["blockedReason"].as_str();
        if !matches!(
            reason,
            Some("parent_escalated_decision" | "parent_decision_pending_delivery")
        ) {
            return None;
        }
        Some(if reason == Some("parent_escalated_decision") {
            "waiting_user"
        } else {
            "waiting_agent"
        })
    }

    pub(super) fn commit_worker_question(
        &self,
        plan: &mut Value,
        question: &Value,
    ) -> Result<(), ProjectError> {
        let bound = binding(plan, None)?;
        let checkpoint = self
            .load_worker_checkpoint(plan)?
            .ok_or_else(|| ProjectError::code("worker_checkpoint_unavailable"))?;
        let payload =
            validate_parent_question(question["payload"].clone()).map_err(ProjectError::code)?;
        let call_id = question["id"]
            .as_str()
            .ok_or_else(|| ProjectError::code("coordination_binding_invalid"))?;
        let max_rounds = plan["delegationOrigin"]["parentCoordinationMaxRounds"]
            .as_u64()
            .unwrap_or_else(|| self.parent_question_round_limit(&bound.workspace_id));
        let no_progress = self.answer_observed_without_progress(plan, &bound)?;
        let row = self
            .coordination_hub()?
            .commit_parent_coordination(transaction(
                bound,
                Command::Question {
                    payload,
                    call_id: call_id.to_owned(),
                    legacy_request_id: None,
                    checkpoint_ref: checkpoint.identity.stream_id,
                    max_rounds,
                    answer_observed_without_progress: no_progress,
                },
            ))?;
        self.materialize_coordination(plan, &row)
            .map_err(|error| ProjectError::new("coordination_projection_pending", error.code))
    }

    fn answer_observed_without_progress(
        &self,
        plan: &Value,
        bound: &Binding,
    ) -> Result<bool, ProjectError> {
        let Some(previous) = plan["delegationOrigin"]["lastAnsweredAgentWaitMessageId"].as_str()
        else {
            return Ok(false);
        };
        let ((after_answer, progressed), _) = self.conversations.fold_committed(
            &bound.worker_conversation_id,
            || (false, false),
            |(after_answer, progressed), message, _| {
                if message["kind"] == "agent_answer" && message["replyTo"] == json!([previous]) {
                    *after_answer = true;
                    return Ok(());
                }
                if *after_answer
                    && message["segments"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|segment| {
                            let result = &segment["result"];
                            segment["type"] == "tool-call"
                                && result.is_object()
                                && result["evidence"]["dispatchOutcome"] != "not_dispatched"
                                && result["status"] != "denied"
                                && result["capabilityId"].as_str().is_some_and(|capability| {
                                    !matches!(
                                        capability,
                                        "local.interaction.request_parent_input"
                                            | "local.interaction.notify_parent"
                                    )
                                })
                        })
                {
                    *progressed = true;
                }
                Ok(())
            },
        )?;
        Ok(after_answer
            && !progressed
            && plan["delegationOrigin"]["coordinationAnswerProgress"]
                == self.parent_progress_stamp(plan, bound))
    }

    fn parent_progress_stamp(&self, plan: &Value, bound: &Binding) -> Value {
        let workspace = plan["deliveryBinding"]["worktreePath"]
            .as_str()
            .or_else(|| plan["targetWorkspacePath"].as_str())
            .and_then(|path| fs::canonicalize(path).ok());
        let mut changed: Vec<_> = self
            .session_changed_files(plan)
            .into_iter()
            .filter(|path| crate::memory_secret_reason(path).is_none())
            .map(|path| {
                let metadata = workspace.as_ref().and_then(|root| {
                    let target = fs::canonicalize(root.join(&path)).ok()?;
                    target
                        .starts_with(root)
                        .then(|| fs::metadata(target).ok())
                        .flatten()
                });
                let modified = metadata
                    .as_ref()
                    .and_then(|meta| meta.modified().ok())
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|age| age.as_nanos().to_string());
                (path, metadata.map(|m| m.len()), modified)
            })
            .collect();
        changed.sort_unstable();
        let working_plan = peer_store::WorkingPlanStore::new(&self.data_home)
            .read(&bound.worker_conversation_id)
            .ok()
            .flatten()
            .map(|plan| plan.revision);
        json!({"files":peer_runtime::parent_coordination::journal::digest(&json!(changed)),
            "workingPlanRevision":working_plan, "goalRevision":bound.goal_revision})
    }

    fn checked_plan_for_row(
        &self,
        workspace: &str,
        parent: Option<&str>,
        row: &Value,
    ) -> Result<(Binding, Value), ProjectError> {
        let (bound, plan, target) = self.classify_target(workspace, parent, row)?;
        if target != CoordinationTarget::Ready {
            return Err(ProjectError::code("out_of_scope"));
        }
        Ok((bound, plan))
    }

    fn classify_target(
        &self,
        workspace: &str,
        parent: Option<&str>,
        row: &Value,
    ) -> Result<(Binding, Value, CoordinationTarget), ProjectError> {
        let stored = stored_binding(row)?;
        if stored.workspace_id != workspace
            || stored.target_conversation().is_none()
            || parent.is_some_and(|parent| Some(parent) != stored.target_conversation())
        {
            return Err(ProjectError::code("out_of_scope"));
        }
        let plan = self.plan_for_bot(
            workspace,
            &stored.parent_conversation_id,
            &stored.session_id,
        )?;
        if binding(&plan, None)? != stored || stopped(&plan) {
            return Err(ProjectError::code("coordination_request_stale"));
        }
        let profile = self
            .profiles
            .read_strict(workspace)?
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("out_of_scope"))?;
        if !crate::runtime_binding::authorized_main_conversation(
            &self.conversations,
            &profile,
            &stored.parent_conversation_id,
        )? {
            return Err(ProjectError::code("out_of_scope"));
        }
        let target = if let Some(id) = stored.matter_id.as_deref() {
            if stored.target_conversation() != Some(id) {
                return Err(ProjectError::code("out_of_scope"));
            }
            match self.conversations.read_metadata(id)?.metadata {
                Some(meta)
                    if crate::runtime_binding::matter_conversation_owned(&profile, id, &meta) =>
                {
                    CoordinationTarget::Ready
                }
                Some(_) => return Err(ProjectError::code("out_of_scope")),
                None => CoordinationTarget::MissingMatterThread,
            }
        } else {
            CoordinationTarget::Ready
        };
        Ok((stored, plan, target))
    }

    pub(crate) fn escalate_worker_question(
        &self,
        workspace: &str,
        parent: &str,
        input: EscalateWorkerQuestion,
    ) -> Result<Value, ProjectError> {
        let _transition = self.transition_lock()?;
        self.escalate_worker_question_locked(workspace, parent, input)
    }

    pub(crate) fn covering_native_gate(
        &self,
        plan: &Value,
    ) -> Result<Option<NativeGate>, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let workspace = origin["workspaceId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let approval = self
            .approvals
            .list(Some(workspace), None)?
            .into_iter()
            .filter(|row| {
                row["state"] == "open"
                    && (row["sessionId"] == origin["sessionId"] || row["planId"] == plan_id)
                    && (row["sessionId"].is_null() || row["sessionId"] == origin["sessionId"])
                    && (row["planId"].is_null() || row["planId"] == plan_id)
            })
            .filter_map(|row| row["approvalId"].as_str().map(str::to_owned))
            .min();
        if let Some(gate_id) = approval {
            return Ok(Some(NativeGate {
                gate_id,
                gate_kind: NativeGateKind::Approval,
            }));
        }
        let runner = &plan["runner"];
        let kind = if matches!(
            runner["blockedReason"].as_str(),
            Some("execution_outcome_unknown" | "cancelled_outcome_unknown")
        ) {
            Some(NativeGateKind::UnknownOutcome)
        } else if runner["status"] == "budget_exhausted"
            || origin["workerTurnLimit"]
                .as_u64()
                .is_some_and(|limit| origin["workerTurnsUsed"].as_u64().unwrap_or(0) >= limit)
        {
            Some(NativeGateKind::BudgetExhausted)
        } else if runner["blockedReason"] != "parent_escalated_decision"
            && (runner["waitingOnUser"] == true
                || runner["status"] == "waiting_user"
                || runner["blockedReason"] == "manual_dod_confirmation_required")
        {
            Some(NativeGateKind::WaitingUser)
        } else {
            None
        };
        let claim = if kind == Some(NativeGateKind::UnknownOutcome) {
            crate::obligation::host_resource_plan_from_plan(plan)
                .and_then(|p| {
                    peer_store::ExecutionResourceStore::open_existing(&self.data_home)
                        .ok()?
                        .claims_for(&p)
                        .ok()
                })
                .and_then(|claims| {
                    claims
                        .into_iter()
                        .filter(|claim| {
                            matches!(claim["state"].as_str(), Some("draining" | "reconciling"))
                        })
                        .filter_map(|claim| claim["claimId"].as_str().map(str::to_owned))
                        .min()
                })
        } else {
            None
        };
        Ok(kind.map(|gate_kind| NativeGate {
            gate_id: claim.unwrap_or_else(|| plan_id.to_owned()),
            gate_kind,
        }))
    }

    fn escalate_worker_question_locked(
        &self,
        workspace: &str,
        parent: &str,
        input: EscalateWorkerQuestion,
    ) -> Result<Value, ProjectError> {
        let hub = self.coordination_hub()?;
        let state = hub.read_state(workspace)?;
        let target = match (&input.request_id, &input.source_notice_id) {
            (Some(id), None) => &state["agentRequests"][id],
            (None, Some(id)) => &state["agentMessages"][id],
            _ => return Err(ProjectError::code("tool_arguments_invalid")),
        };
        let (bound, mut plan) = self.checked_plan_for_row(workspace, Some(parent), target)?;
        if target["revision"].as_u64() != Some(input.expected_revision)
            || input.request_id.is_some()
                && (target["status"] != "open" || target["responder"] != "parent")
        {
            return Err(ProjectError::code("coordination_request_stale"));
        }

        let command = match self.covering_native_gate(&plan)? {
            Some(gate) => Command::LinkNativeGate { input, gate },
            None => {
                self.check_recovery_gates(&plan)?;
                Command::Escalate { input }
            }
        };
        let row = hub.commit_parent_coordination(transaction(bound, command))?;
        self.materialize_coordination(&mut plan, &row)?;
        let mut result = json!({"ok":true,"requestId":row["requestId"],"revision":row["revision"],"decisionCard":row["decisionCard"]});
        if row["linkedNativeGate"].is_object() {
            result["linkedNativeGate"] = row["linkedNativeGate"].clone();
            result["disposition"] = json!("covered_by_native_gate");
        }
        Ok(result)
    }

    pub(crate) fn matter_coordination_decisions(
        &self,
        workspace: &str,
    ) -> Result<Vec<Value>, ProjectError> {
        let hub = self.coordination_hub()?;
        if !hub.holds(workspace) || !hub.has_parent_protocol(workspace) {
            return Ok(Vec::new());
        }
        let state = hub.read_state(workspace)?;
        Ok(state["agentRequests"].as_object().into_iter().flat_map(|requests| requests.values())
            .filter(|row| row["binding"]["matterId"].is_string()
                && (row["decisionCard"].is_object() || row["userDecisionReceipt"].is_object()))
            .filter_map(|row| {
                let (binding, plan) = self.checked_plan_for_row(workspace, None, row).ok()?;
                let safe = crate::coordination_log::safe_coordination_row(&self.data_home, &plan, row);
                let escalation = state["parentCoordination"]["items"].as_object().into_iter()
                    .flat_map(|items| items.values())
                    .find(|item| item["kind"] == "escalated" && item["requestId"] == row["requestId"]
                        && item["disposition"] == "open")?;
                let original = if safe["decisionCard"].is_object() && safe["decisionCard"]["unavailable"] != true {
                    safe["decisionCard"].clone()
                } else if safe["userDecisionReceipt"]["receiptId"].is_string()
                    && safe["payload"]["question"].is_string()
                {
                    let mut options = safe["payload"]["options"].as_array().cloned().unwrap_or_default();
                    if safe["recommendedOptionId"].is_string() {
                        for option in &mut options {
                            option["recommended"] = json!(option["id"] == safe["recommendedOptionId"]);
                        }
                    }
                    json!({"kind":"needs-you","requestId":safe["requestId"],
                        "revision":safe["userDecisionReceipt"]["requestRevision"],
                        "question":safe["payload"]["question"],"context":safe["payload"]["context"],
                        "parentRationale":safe["parentRationale"],"options":options,"freeText":true})
                } else { Value::Null };
                Some(json!({
                    "matterId":binding.matter_id, "requestId":row["requestId"],"revision":row["revision"],
                    "escalationItemId":escalation["itemId"], "escalatedAt":escalation["occurredAt"],
                    "open":row["status"] == "open" && row["responder"] == "user",
                    "card":original,"receipt":safe["userDecisionReceipt"],
                }))
            })
            .collect())
    }

    pub fn submit_coordination_decision(
        &self,
        input: SubmitCoordinationDecision,
    ) -> Result<UserDecisionReceipt, ProjectError> {
        if peer_runtime::parent_coordination::coordination_payload_sensitive(&json!(input)) {
            return Err(ProjectError::code(
                peer_runtime::parent_coordination::SENSITIVE,
            ));
        }
        let _transition = self.transition_lock()?;
        let hub = self.coordination_hub()?;
        let workspace = input.workspace_id.clone();
        let id = input.request_id.clone();
        let state = hub.read_state(&workspace)?;
        let (bound, mut plan) =
            self.checked_plan_for_row(&workspace, None, &state["agentRequests"][&id])?;
        if self.covering_native_gate(&plan)?.is_some() {
            return Err(ProjectError::code("current_user_required"));
        }
        let receipt =
            hub.commit_parent_coordination(transaction(bound, Command::UserDecision { input }))?;
        let state = hub.read_state(&workspace)?;
        self.materialize_coordination(&mut plan, &state["agentRequests"][&id])?;
        serde_json::from_value(receipt)
            .map_err(|_| ProjectError::code("coordination_receipt_invalid"))
    }

    pub(super) fn answer_coordination_locked(
        &self,
        plan: &mut Value,
        text: &str,
        attachments: &[Value],
        parent_thread: Option<&str>,
        identity: &AnswerIdentity<'_>,
    ) -> Result<Option<WorkSessionSummary>, ProjectError> {
        let Some(hub) = self.parent_coordination.as_deref() else {
            return if identity.explicit() {
                Err(ProjectError::code("coordination_unavailable"))
            } else {
                Ok(None)
            };
        };
        let Some(workspace) = plan["delegationOrigin"]["workspaceId"].as_str() else {
            return Err(ProjectError::code("out_of_scope"));
        };
        if !hub.holds(workspace) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let state = hub.read_state(workspace)?;
        let candidate = identity
            .request_id
            .or_else(|| plan["delegationOrigin"]["agentWaitMessageId"].as_str())
            .or_else(|| {
                let bound = binding(plan, None).ok()?;
                let mut requests = state["agentRequests"].as_object()?.values().filter(|row| {
                    row["binding"] == json!(bound)
                        && row["status"] == "open"
                        && row["responder"] == "parent"
                });
                let first = requests.next()?;
                requests
                    .next()
                    .is_none()
                    .then_some(first["requestId"].as_str())
                    .flatten()
            });
        let Some(id) = candidate.map(str::to_owned) else {
            return if identity.explicit() {
                Err(ProjectError::code("coordination_request_stale"))
            } else {
                Ok(None)
            };
        };
        let row = &state["agentRequests"][&id];
        if row["binding"].is_null() {
            return if identity.explicit() {
                Err(ProjectError::code("coordination_request_stale"))
            } else {
                Ok(None)
            };
        }
        self.checked_plan_for_row(workspace, parent_thread, row)?;
        let bound = binding(plan, None)?;
        if json!(bound) != row["binding"]
            || parent_thread.is_some_and(|thread| Some(thread) != bound.target_conversation())
        {
            return Err(ProjectError::code("out_of_scope"));
        }
        if row["status"] == "answered_by_user"
            && (identity.request_id.is_none() || identity.expected_revision.is_none())
        {
            return Err(ProjectError::code("coordination_request_stale"));
        }
        if row["status"] == "answered_by_user" && row["consumedAt"].is_null() {
            self.materialize_coordination(plan, row)?;
        }
        self.check_recovery_gates(plan)?;
        if let Some(expected) = row["checkpointRef"].as_str()
            && self
                .load_worker_checkpoint(plan)?
                .is_none_or(|checkpoint| checkpoint.identity.stream_id != expected)
        {
            return Err(ProjectError::code("worker_checkpoint_unavailable"));
        }
        let expected = identity
            .expected_revision
            .or_else(|| row["revision"].as_u64())
            .ok_or_else(|| ProjectError::code("coordination_request_stale"))?;
        let row = hub.commit_parent_coordination(transaction(
            bound,
            Command::Answer {
                request_id: id,
                expected_revision: expected,
                receipt_id: identity.receipt_id.map(str::to_owned),
                chosen_option_id: identity.chosen_option_id.map(str::to_owned),
                text: coordination_text(text, 8000, false).map_err(ProjectError::code)?,
                attachments: attachments.to_vec(),
            },
        ))?;
        self.materialize_coordination(plan, &row)?;
        Ok(Some(self.summarize(plan)))
    }

    pub(crate) fn consume_coordination_cancel(
        &self,
        workspace: &str,
        parent: &str,
        session: &str,
        receipt_id: &str,
        request_id: &str,
        expected_revision: u64,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let _transition = self.transition_lock()?;
        let hub = self.coordination_hub()?;
        let state = hub.read_state(workspace)?;
        let (bound, mut plan) = self.checked_plan_for_row(
            workspace,
            Some(parent),
            &state["agentRequests"][request_id],
        )?;
        if bound.session_id != session {
            return Err(ProjectError::code("out_of_scope"));
        }
        let row = hub.commit_parent_coordination(transaction(
            bound,
            Command::Cancel {
                request_id: request_id.to_owned(),
                expected_revision,
                receipt_id: receipt_id.to_owned(),
            },
        ))?;
        self.materialize_coordination(&mut plan, &row)?;
        let cancelled = self.read_plan(plan["planId"].as_str().unwrap_or_default())?;
        Ok(self.summarize(&cancelled))
    }

    fn materialize_coordination(&self, plan: &mut Value, row: &Value) -> Result<(), ProjectError> {
        if row["erased"] == true && row["workerDisposition"] != "cancel_pending" {
            return Ok(());
        }
        let id = row["requestId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("coordination_request_stale"))?;
        let revision = row["revision"]
            .as_u64()
            .ok_or_else(|| ProjectError::code("coordination_request_stale"))?;
        if plan["delegationOrigin"]["coordinationRequestId"] == id
            && plan["delegationOrigin"]["coordinationRequestRevision"].as_u64() == Some(revision)
        {
            return Ok(());
        }
        let at = now_iso();
        match row["workerDisposition"].as_str() {
            Some("waiting_agent" | "waiting_user" | "parent_decision_pending_delivery") => {
                let waiting_user = row["workerDisposition"] == "waiting_user";
                plan["delegationOrigin"]["agentWaitMessageId"] = json!(id);
                plan["delegationOrigin"]["agentWaitQuestion"] = row["payload"]["question"].clone();
                plan["runner"]["status"] = json!(if waiting_user {
                    "waiting_user"
                } else {
                    "blocked"
                });
                plan["runner"]["waitingOnUser"] = json!(waiting_user);
                plan["runner"]["blockedReason"] = json!(match row["workerDisposition"].as_str() {
                    Some("waiting_user") => "parent_escalated_decision",
                    Some("parent_decision_pending_delivery") => "parent_decision_pending_delivery",
                    _ => "waiting_parent_agent",
                });
            }
            Some("answer_pending") => {
                let bound = stored_binding(row)?;
                let answer = &row["parentAnswer"];
                let mut content = answer["text"].as_str().unwrap_or("").to_owned();
                if let Some(option) = row["userDecisionReceipt"]["chosenOption"]["label"]
                    .as_str()
                    .or_else(|| row["userDecisionReceipt"]["freeText"].as_str())
                {
                    content =
                        format!("Recorded user decision:\n{option}\n\nParent handoff:\n{content}");
                }
                let running_notification =
                    row["checkpointRef"].is_null() && self.load_worker_checkpoint(plan)?.is_none();
                if running_notification {
                    let seq = plan["delegationOrigin"]["pendingSteerSeq"]
                        .as_u64()
                        .unwrap_or(0)
                        .checked_add(1)
                        .ok_or_else(|| ProjectError::code("session_message_limit"))?;
                    let mailbox = plan["conversationId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
                    self.conversations.append_message_idempotent(mailbox,&json!({
                        "id":answer["id"],"role":"user","kind":"agent_answer","replyTo":[id],"content":content,
                        "senderRole":"parent_bot","senderKind":"parent_steer",
                        "attachments":answer["attachments"],"createdAt":answer["createdAt"],
                        "followUpEpoch":bound.follow_up_epoch,"steerSeq":seq,"receiptId":row["userDecisionReceipt"]["receiptId"],
                    }),&at,None)?;
                    plan["delegationOrigin"]["pendingSteerSeq"] = json!(seq);
                    plan["delegationOrigin"]["pendingSteerEpoch"] = json!(bound.follow_up_epoch);
                    plan["runner"]["status"] = json!("running");
                } else {
                    let checkpoint = self
                        .load_worker_checkpoint(plan)?
                        .ok_or_else(|| ProjectError::code("worker_checkpoint_unavailable"))?;
                    if row["checkpointRef"]
                        .as_str()
                        .is_some_and(|expected| checkpoint.identity.stream_id != expected)
                    {
                        return Err(ProjectError::code("worker_checkpoint_unavailable"));
                    }
                    self.conversations.append_message_idempotent(&bound.worker_conversation_id,&json!({
                        "id":answer["id"],"role":"user","kind":"agent_answer","replyTo":[id],"content":content,
                        "senderRole":"parent_bot","senderKind":"parent_steer",
                        "attachments":answer["attachments"],"createdAt":answer["createdAt"],
                        "receiptId":row["userDecisionReceipt"]["receiptId"],
                    }),&at,None)?;
                    plan["delegationOrigin"]["continueWorkerConversation"] = json!(true);
                    plan["delegationOrigin"]["phase"] = json!("queued");
                    plan["status"] = json!("accepted");
                    plan["runner"]["status"] = json!("running");
                }
                plan["delegationOrigin"]["agentWaitMessageId"] = Value::Null;
                plan["delegationOrigin"]["agentWaitQuestion"] = Value::Null;
                plan["delegationOrigin"]["lastAnsweredAgentWaitMessageId"] = json!(id);
                plan["delegationOrigin"]["coordinationAnswerProgress"] =
                    self.parent_progress_stamp(plan, &bound);
                plan["runner"]["waitingOnUser"] = json!(false);
                plan["runner"]["blockedReason"] = Value::Null;
            }
            Some("cancel_pending") => {
                return self
                    .apply_session_control(
                        plan.clone(),
                        row["sessionId"]
                            .as_str()
                            .ok_or_else(|| ProjectError::code("coordination_request_stale"))?,
                        "cancel",
                        "user_decision_cancel",
                        SessionControlOrigin::User,
                    )
                    .map(|_| ());
            }
            _ => return Ok(()),
        }
        plan["delegationOrigin"]["coordinationRequestId"] = json!(id);
        plan["delegationOrigin"]["coordinationRequestRevision"] = json!(revision);
        plan["updatedAt"] = json!(at);
        self.write_plan(plan)
    }

    fn adopt_legacy_parent_questions_locked(
        &self,
        workspace: &str,
        hub: &CoordinationHub,
    ) -> Result<(), ProjectError> {
        let ledger = hub.read_state(workspace)?;
        for mut plan in self.workspace_plans_matching(workspace, |plan| {
            plan["runner"]["blockedReason"] == "waiting_parent_agent"
                && !plan["delegationOrigin"]["coordinationRequestId"].is_string()
                && !stopped(plan)
        }) {
            let origin = &plan["delegationOrigin"];
            let (Some(id), Some(question)) = (
                origin["agentWaitMessageId"].as_str(),
                origin["agentWaitQuestion"].as_str(),
            ) else {
                continue;
            };
            if ledger["agentRequests"][id]["binding"].is_null()
                && !ledger["agentRequests"][id].is_null()
            {
                continue;
            }
            let (Ok(bound), Ok(Some(checkpoint))) =
                (binding(&plan, None), self.load_worker_checkpoint(&plan))
            else {
                continue;
            };
            let Ok(payload) = validate_parent_question(json!({"question":question})) else {
                continue;
            };
            let max_rounds = self.parent_question_round_limit(workspace);
            let row = hub.commit_parent_coordination(transaction(
                bound,
                Command::Question {
                    call_id: id.to_owned(),
                    legacy_request_id: Some(id.to_owned()),
                    payload,
                    checkpoint_ref: checkpoint.identity.stream_id,
                    max_rounds,
                    answer_observed_without_progress: false,
                },
            ))?;
            self.materialize_coordination(&mut plan, &row)?;
        }
        Ok(())
    }

    pub(super) fn record_parent_steer_locked(
        &self,
        plan: &Value,
        steer_seq: u64,
        message_id: &str,
        text: &str,
    ) -> Result<(), ProjectError> {
        let Ok(bound) = binding(plan, None) else {
            return Ok(());
        };
        let Some(hub) = self
            .parent_coordination
            .as_deref()
            .filter(|hub| hub.has_parent_protocol(&bound.workspace_id))
        else {
            return Ok(());
        };
        hub.commit_parent_coordination(transaction(
            bound,
            Command::RecordSteer {
                steer_seq,
                message_id: message_id.to_owned(),
                text: text.to_owned(),
            },
        ))?;
        Ok(())
    }

    pub(super) fn close_coordination_for_plan_locked(
        &self,
        plan: &Value,
        reason: &str,
    ) -> Result<(), ProjectError> {
        let Ok(bound) = binding(plan, None) else {
            return Ok(());
        };
        let Some(hub) = self
            .parent_coordination
            .as_deref()
            .filter(|hub| hub.has_parent_protocol(&bound.workspace_id))
        else {
            return Ok(());
        };
        let state = hub.read_state(&bound.workspace_id)?;
        for row in state["agentRequests"]
            .as_object()
            .into_iter()
            .flat_map(|map| map.values())
        {
            if row["binding"] != json!(bound)
                || row["closeReason"].is_string()
                || row["status"] != "open"
                    && !(row["status"] == "answered_by_user" && row["consumedAt"].is_null())
            {
                continue;
            }
            let Some(id) = row["requestId"].as_str() else {
                continue;
            };
            let Some(revision) = row["revision"].as_u64() else {
                continue;
            };
            hub.commit_parent_coordination(transaction(
                bound.clone(),
                Command::Close {
                    request_id: id.to_owned(),
                    expected_revision: revision,
                    reason: reason.to_owned(),
                },
            ))?;
        }
        Ok(())
    }

    pub(crate) fn recover_parent_coordination(&self, workspace: &str) -> Result<(), ProjectError> {
        let _transition = self.transition_lock()?;
        let hub = self.coordination_hub()?;
        for mut plan in self.workspace_plans_matching(workspace, |plan| {
            plan["delegationOrigin"]["phase"] == "coordination_dispatch_pending"
        }) {
            self.finish_parent_dispatch(&mut plan)?;
        }
        self.adopt_legacy_parent_questions_locked(workspace, hub)?;
        let state = hub.read_state(workspace)?;
        let mut rows: Vec<_> = state["agentRequests"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter(|row| row["binding"].is_object())
            .collect();
        rows.sort_unstable_by_key(|row| {
            row["seq"]
                .as_str()
                .and_then(|seq| seq.parse::<u64>().ok())
                .unwrap_or(0)
        });
        let mut seen = HashSet::new();
        for row in rows.into_iter().rev() {
            if let Ok((bound, mut plan)) = self.checked_plan_for_row(workspace, None, row)
                && seen.insert(bound.session_id.clone())
            {
                self.materialize_coordination(&mut plan, row)?;
                if row["linkedNativeGate"].is_object()
                    && self.covering_native_gate(&plan)?.is_some()
                {
                    continue;
                }
                if matches!(row["status"].as_str(), Some("open" | "answered_by_user"))
                    && let (Some(id), Some(revision)) =
                        (row["requestId"].as_str(), row["revision"].as_u64())
                {
                    // Retry the local handoff after a crash between failure and escalation.
                    let wake = &state["parentCoordination"]["wakes"][id];
                    if wake["kind"] == "worker_question"
                        && wake["attempts"] == 3
                        && row["responder"] == "parent"
                        && let Some(target) = bound.target_conversation()
                    {
                        self.escalate_failed_wake(workspace, target, wake, revision)?;
                        continue;
                    }
                    hub.commit_parent_coordination(transaction(
                        bound,
                        Command::RecoverWake {
                            request_id: id.to_owned(),
                            expected_revision: revision,
                        },
                    ))?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn has_due_coordination_wakes(&self, workspace: &str, now_ms: i64) -> bool {
        self.scan_wakes(workspace, None, now_ms)
            .is_ok_and(|scan| !scan.ready.is_empty() || !scan.missing.is_empty())
    }

    pub(crate) fn coordination_wakes(
        &self,
        workspace: &str,
        parent: Option<&str>,
        now_ms: i64,
    ) -> Result<Vec<Value>, ProjectError> {
        Ok(self.scan_wakes(workspace, parent, now_ms)?.ready)
    }

    // Only host write paths call this. An earlier probe cannot authorize creation:
    // re-read the journal and plans under the same lock as answers and cancellation.
    pub(crate) fn prepare_coordination_wakes(
        &self,
        workspace: &str,
        now_ms: i64,
    ) -> Result<Vec<Value>, ProjectError> {
        let scan = self.scan_wakes(workspace, None, now_ms)?;
        if scan.missing.is_empty() {
            return Ok(scan.ready);
        }
        let hub = self.coordination_hub()?;
        let epoch = hub
            .lease_epoch(workspace)
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let _transition = self.transition_lock()?;
        let current = self.scan_wakes(workspace, None, now_ms)?;
        let profile = self
            .profiles
            .read_strict(workspace)?
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("out_of_scope"))?;
        let root = profile
            .agent_conversation_id
            .as_deref()
            .ok_or_else(|| ProjectError::code("out_of_scope"))?;
        let service = crate::matter::MatterService::new(&self.data_home);
        let mut attempted = HashSet::new();
        for bound in current.missing {
            let Some(id) = bound.matter_id.as_deref() else {
                continue;
            };
            if !attempted.insert(id.to_owned()) {
                continue;
            }
            if !hub.holds_generation(workspace, &epoch) {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            let result = service.ensure_coordination_thread(id, &bound, root);
            let mut retry = self
                .thread_retry_after
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            retry.retain(|_, deadline| *deadline > now_ms);
            if let Err(error) = result {
                retry.insert(id.to_owned(), now_ms.saturating_add(15_000));
                peer_runtime::diagnostics::stderr_line(format_args!(
                    "coordination_thread_retry workspace={workspace} matter={id} error={error:?}"
                ));
            }
        }
        // Never deliver a missing target or reuse a pre-creation authorization.
        self.coordination_wakes(workspace, None, now_ms)
    }

    fn scan_wakes(
        &self,
        workspace: &str,
        parent: Option<&str>,
        now_ms: i64,
    ) -> Result<WakeScan, ProjectError> {
        let hub = self.coordination_hub()?;
        if !hub.has_parent_protocol(workspace) || !hub.holds(workspace) {
            return Ok(WakeScan::default());
        }
        let snapshot = hub.read_shared_snapshot(workspace)?;
        let state = &snapshot.state;
        let mut ready = Vec::new();
        let mut missing = Vec::new();
        for wake in state["parentCoordination"]["wakes"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
        {
            let kind = wake["kind"].as_str().unwrap_or("");
            if !matches!(
                kind,
                "worker_notice" | "worker_question" | "user_decision_receipt"
            ) || wake["dueMs"].as_i64().is_none_or(|due| due > now_ms)
                || !unobserved(wake)
            {
                continue;
            }
            // A scoped scan normally sees wakes for other threads too.
            if parent.is_some_and(|id| {
                stored_binding(wake).is_ok_and(|b| b.target_conversation() != Some(id))
            }) {
                continue;
            }
            let (bound, plan, target) = match self.classify_target(workspace, parent, wake) {
                Ok(pair) => pair,
                Err(error) => {
                    let permanent = matches!(
                        error.code,
                        "out_of_scope" | "coordination_request_stale" | "superseded"
                    );
                    eprintln!(
                        "{}",
                        json!({"event":"coordination_wake_filtered","workspaceId":workspace,"wakeId":wake["id"],"seq":wake["seq"],"reason":error.code,"retryable":!permanent})
                    );
                    // Leave the journal untouched for the next scan. One bad read
                    // must not starve unrelated sessions.
                    continue;
                }
            };
            if matches!(kind, "worker_notice" | "worker_question")
                && Self::is_handoff_repair_epoch(&plan)
            {
                continue;
            }
            let id = wake["id"].as_str().unwrap_or("");
            let seq = wake["seq"].as_str().unwrap_or("");
            let row = if kind == "worker_notice" {
                &state["agentMessages"][wake["noticeId"].as_str().unwrap_or("")]
            } else {
                &state["agentRequests"][wake["requestId"].as_str().unwrap_or("")]
            };
            if kind == "worker_question"
                && (row["status"] != "open" || row["responder"] != "parent")
            {
                continue;
            }
            if state["parentCoordination"]["erasedSessions"][&bound.session_id].is_string()
                || row["binding"] != wake["binding"]
                || (kind == "worker_notice"
                    && (row["noticeId"] != wake["noticeId"] || row["seq"] != wake["seq"]))
                || (kind != "worker_notice" && row["requestId"] != wake["requestId"])
            {
                continue;
            }
            if let Some(matter) = bound.matter_id.as_deref() {
                if !crate::matter::MatterService::new(&self.data_home)
                    .current_coordination_worker(matter, &bound)
                {
                    continue;
                }
                if target == CoordinationTarget::MissingMatterThread {
                    if kind != "user_decision_receipt"
                        && !self
                            .thread_retry_after
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(matter)
                            .is_some_and(|deadline| *deadline > now_ms)
                        && hub
                            .lease_epoch(workspace)
                            .is_some_and(|epoch| hub.holds_generation(workspace, &epoch))
                    {
                        missing.push(bound);
                    }
                    continue;
                }
            }
            let safe = crate::coordination_log::safe_coordination_row(&self.data_home, &plan, row);
            let payload = match kind {
                "worker_notice" => {
                    json!({"noticeId":row["noticeId"],"notice":safe["payload"],"coalescedCount":wake["coalescedCount"]})
                }
                "worker_question" => {
                    json!({"requestId":row["requestId"],"revision":row["revision"],
                    "responder":row["responder"],"question":safe["payload"]["question"],"questionPayload":safe["payload"],
                    "loopGuardTriggered":row["loopGuardTriggered"],"recentQuestions":safe["recentQuestions"]})
                }
                _ => {
                    json!({"requestId":row["requestId"],"revision":row["revision"],"receipt":safe["userDecisionReceipt"]})
                }
            };
            ready.push(json!({
                "eventId":format!("adr143-{id}-{seq}"),"kind":kind,"workspaceId":workspace,"sessionId":bound.session_id,
                "at":wake["at"],"payload":payload,
                "targetConversationId":bound.target_conversation(),
                "coordinationAttempts":wake["attempts"],"coordinationWakeId":id,"coordinationSeq":seq,"priority":wake["priority"],"binding":bound,
            }));
        }
        ready.sort_by_key(|event| {
            (
                event["priority"].as_u64().unwrap_or(4),
                event["coordinationSeq"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0),
            )
        });
        ready.truncate(32);
        Ok(WakeScan { ready, missing })
    }

    pub(crate) fn admit_coordination_wakes(
        &self,
        events: &mut Vec<Value>,
    ) -> Result<(), ProjectError> {
        if !events.iter().any(|event| {
            event["kind"] == "worker_notice" && event["coordinationWakeId"].is_string()
        }) {
            return Ok(());
        }
        let _transition = self.transition_lock()?;
        let hub = self.coordination_hub()?;
        let mut stale = HashSet::new();
        for event in events.iter().filter(|event| {
            event["kind"] == "worker_notice" && event["coordinationWakeId"].is_string()
        }) {
            let bound = stored_binding(event)?;
            let id = event["coordinationWakeId"].as_str().unwrap_or("");
            let seq = event["coordinationSeq"].as_str().unwrap_or("");
            let result = hub.commit_parent_coordination(transaction(
                bound,
                Command::AdmitNotice {
                    group_id: id.to_owned(),
                    seq: seq.to_owned(),
                },
            ));
            if let Err(error) = result {
                if !matches!(
                    error.code,
                    "coordination_request_stale" | "coordination_payload_erased"
                ) {
                    return Err(error);
                }
                stale.insert(event["eventId"].as_str().unwrap_or_default().to_owned());
            }
        }
        events.retain(|event| !stale.contains(event["eventId"].as_str().unwrap_or_default()));
        Ok(())
    }

    // Successful model completion alone does not discharge an open question.
    pub(crate) fn retry_coordination_wakes(
        &self,
        workspace: &str,
        parent: &str,
        events: &[Value],
        failure: Option<&str>,
    ) -> Result<(), ProjectError> {
        for event in events {
            let Some(id) = event["coordinationWakeId"].as_str() else {
                continue;
            };
            if failure.is_none() && event["kind"] == "worker_notice" {
                continue;
            }
            let _transition = self.transition_lock()?;
            let Ok((bound, _)) = self.checked_plan_for_row(workspace, Some(parent), event) else {
                continue;
            };
            let code = failure.unwrap_or("coordination_unanswered");
            let wake = self
                .coordination_hub()?
                .commit_parent_coordination(transaction(
                    bound,
                    Command::FailWake {
                        id: id.into(),
                        seq: event["coordinationSeq"].as_str().unwrap_or_default().into(),
                        attempts: event["coordinationAttempts"].as_u64().unwrap_or(0),
                        code: code.into(),
                    },
                ))?;
            if wake["kind"] == "worker_question" && wake["dueMs"].is_null() {
                self.escalate_failed_wake(
                    workspace,
                    parent,
                    &wake,
                    event["payload"]["revision"].as_u64().unwrap_or_default(),
                )?;
            }
        }
        Ok(())
    }

    fn escalate_failed_wake(
        &self,
        workspace: &str,
        parent: &str,
        wake: &Value,
        revision: u64,
    ) -> Result<(), ProjectError> {
        let code = wake["lastError"]
            .as_str()
            .unwrap_or("coordination_wake_failed");
        self.escalate_worker_question_locked(
            workspace,
            parent,
            EscalateWorkerQuestion {
                request_id: wake["requestId"].as_str().map(str::to_owned),
                source_notice_id: None,
                expected_revision: revision,
                reason: CoordinationEscalationReason::CoordinationWakeFailed,
                parent_rationale: format!(
                    "主机器人未能自动回复（{code}），请检查模型或直接在此回复。"
                ),
                recommended_option_id: None,
                question: None,
                options: None,
            },
        )?;
        Ok(())
    }

    pub(crate) fn settle_coordination_wakes(
        &self,
        workspace: &str,
        parent: &str,
        events: &[Value],
        observe: bool,
        acknowledge: bool,
    ) -> Result<(), ProjectError> {
        if !events
            .iter()
            .any(|event| event["coordinationWakeId"].is_string())
        {
            return Ok(());
        }
        let _transition = self.transition_lock()?;
        let hub = self.coordination_hub()?;
        for event in events
            .iter()
            .filter(|event| event["coordinationWakeId"].is_string())
        {
            if event["kind"] == "worker_question" && event["payload"]["loopGuardTriggered"] == true
            {
                let id = event["payload"]["requestId"].as_str().unwrap_or("");
                let state = hub.read_state(workspace)?;
                let row = &state["agentRequests"][id];
                if row["status"] == "open"
                    && row["responder"] == "parent"
                    && let Some(revision) = row["revision"].as_u64()
                {
                    let result = self.escalate_worker_question_locked(workspace,parent,EscalateWorkerQuestion {
                        request_id:Some(id.to_owned()),source_notice_id:None,expected_revision:revision,
                        reason:CoordinationEscalationReason::CoordinationLoopGuard,
                        parent_rationale:"The Worker is blocked by the coordination loop guard. A decision is required to continue.".into(),
                        recommended_option_id:None,question:None,options:None,
                    });
                    if let Err(error) = result
                        && !matches!(
                            error.code,
                            "current_user_required"
                                | "worker_budget_exhausted"
                                | "coordination_request_stale"
                                | "coordination_payload_erased"
                                | "out_of_scope"
                        )
                    {
                        return Err(error);
                    }
                }
                continue;
            }
            // Only notices can be settled by observation. Questions require an answer.
            // User receipts retain their delivery obligation until consumed.
            if !observe || event["kind"] != "worker_notice" {
                continue;
            }
            let bound = stored_binding(event)?;
            let result = hub.commit_parent_coordination(transaction(
                bound,
                Command::Observe {
                    id: event["coordinationWakeId"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned(),
                    observed_seq: event["coordinationSeq"].as_str().unwrap_or("").to_owned(),
                    acknowledge,
                },
            ));
            if let Err(error) = result
                && !matches!(
                    error.code,
                    "coordination_request_stale" | "coordination_payload_erased" | "out_of_scope"
                )
            {
                return Err(error);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_scope_requires_each_link_to_be_a_direct_thread_of_the_same_root() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, mut profile) = host.bind_workspace(dir.path(), None).unwrap();
        let (_, foreign) = host.bind_workspace(other.path(), None).unwrap();
        let root = profile.agent_conversation_id.clone().unwrap();
        let foreign = foreign.agent_conversation_id.unwrap();
        let store = host.conversations();
        let mut previous = root.clone();
        for (id, role) in [
            ("middle", "project_agent"),
            ("tail", "project_agent"),
            ("matter", "matter_thread"),
            ("worker", "work_session"),
        ] {
            store
                .create_project_conversation(
                    &peer_store::NewProjectConversation {
                        id: Some(id),
                        title: "Test",
                        workspace_id: &entry.workspace_id,
                        workspace_path: None,
                        role,
                        parent_conversation_id: None,
                        mode: "project_agent",
                        created_at: &now_iso(),
                    },
                    None,
                    None,
                )
                .unwrap();
            store
                .fixture_edit_metadata(id, |row| row["directConversationRoot"] = json!(root))
                .unwrap();
            if role == "project_agent" {
                store
                    .fixture_edit_metadata(&previous, |row| row["handoffDestinationId"] = json!(id))
                    .unwrap();
                previous = id.to_owned();
            }
        }
        profile.active_conversation_id = Some("tail".into());
        let allowed =
            |id| crate::runtime_binding::authorized_main_conversation(store, &profile, id).unwrap();
        for id in [&root, "middle", "tail"] {
            assert!(allowed(id));
        }
        for id in [foreign.as_str(), "matter", "worker", "forged"] {
            store
                .fixture_edit_metadata(&root, |row| row["handoffDestinationId"] = json!(id))
                .unwrap();
            assert!(!allowed(id));
            assert!(!allowed("tail"));
        }
    }

    #[test]
    fn restart_scans_only_open_questions_without_reissuing_closed_requests() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(root.path(), None).unwrap();
        let workspace = entry.workspace_id;
        host.ensure_lease(&workspace).unwrap();
        let mut requests = vec![];
        for index in 0..3 {
            let plan = json!({
                "planId":format!("plan-{index}"),"conversationId":format!("worker-{index}"),"title":"Question","status":"executing","updatedAt":now_iso(),
                "delegationOrigin":{"workspaceId":workspace,"parentConversationId":profile.agent_conversation_id,
                    "workerConversationId":format!("worker-{index}"),"sessionId":format!("session-{index}"),"executionGeneration":"execution",
                    "depth":1,"phase":"running","readOnly":true},
                "runner":{"status":"blocked","blockedReason":"waiting_parent_agent"}
            });
            host.supervisor().save_plan_json(&plan).unwrap();
            let commit = |command| {
                host.coordination()
                    .commit_parent_coordination(transaction(binding(&plan, None).unwrap(), command))
                    .unwrap()
            };
            let question = commit(Command::Question {
                call_id: format!("call-{index}"),
                legacy_request_id: None,
                checkpoint_ref: "checkpoint".into(),
                payload: validate_parent_question(json!({"question":"Which path?"})).unwrap(),
                max_rounds: MAX_PARENT_QA_ROUNDS,
                answer_observed_without_progress: false,
            });
            if index < 2 {
                commit(Command::Close {
                    request_id: question["requestId"].as_str().unwrap().into(),
                    expected_revision: 1,
                    reason: "cancelled".into(),
                });
            }
            requests.push(question);
        }
        host.close();
        let restarted = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        restarted.ensure_lease(&workspace).unwrap();
        for _ in 0..2 {
            let supervisor = restarted.supervisor();
            supervisor.recover_parent_coordination(&workspace).unwrap();
            let events = supervisor
                .coordination_wakes(&workspace, None, i64::MAX)
                .unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["payload"]["requestId"], requests[2]["requestId"]);
            assert_eq!(events[0]["coordinationSeq"], requests[2]["seq"]);
            let state = restarted.coordination().read_state(&workspace).unwrap();
            assert_eq!(state["agentRequests"].as_object().unwrap().len(), 3);
            for prior in &requests[..2] {
                assert_eq!(
                    state["agentRequests"][prior["requestId"].as_str().unwrap()]["status"],
                    "closed"
                );
            }
        }
    }

    #[test]
    fn exhausted_question_transfers_once_to_user_without_permission_request() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(root.path(), Some("Wake Bot")).unwrap();
        let workspace = entry.workspace_id;
        let parent = profile.agent_conversation_id.unwrap();
        host.ensure_lease(&workspace).unwrap();
        let supervisor = host.supervisor();
        let plan = json!({
            "planId":"retry-plan","conversationId":"worker","title":"Question","status":"accepted","updatedAt":now_iso(),
            "delegationOrigin":{"workspaceId":workspace,"parentConversationId":parent,
                "workerConversationId":"worker","sessionId":"retry-session","executionGeneration":"execution",
                "depth":1,"phase":"running","readOnly":true},
            "runner":{"status":"blocked","blockedReason":"waiting_parent_agent"},
        });
        supervisor.save_plan_json(&plan).unwrap();
        let commit = |command, now_ms| {
            let mut tx = transaction(binding(&plan, None).unwrap(), command);
            tx.now_ms = now_ms;
            host.coordination().commit_parent_coordination(tx).unwrap()
        };
        let row = commit(
            Command::Question {
                call_id: "question".into(),
                legacy_request_id: None,
                checkpoint_ref: "checkpoint".into(),
                payload: validate_parent_question(json!({"question":"Which path?"})).unwrap(),
                max_rounds: MAX_PARENT_QA_ROUNDS,
                answer_observed_without_progress: false,
            },
            0,
        );
        let id = row["requestId"].as_str().unwrap();
        for (attempts, at) in [(0, 0), (1, 15000)] {
            commit(
                Command::FailWake {
                    id: id.into(),
                    seq: row["seq"].as_str().unwrap().into(),
                    attempts,
                    code: "model_timeout".into(),
                },
                at,
            );
            assert!(!supervisor.has_due_coordination_wakes(&workspace, at + 1));
        }
        let events = supervisor
            .coordination_wakes(&workspace, None, 75000)
            .unwrap();
        assert_eq!(events.len(), 1);
        supervisor
            .settle_coordination_wakes(&workspace, &parent, &events, true, true)
            .unwrap();
        assert!(host.has_pending_wake_work(&workspace));
        supervisor
            .retry_coordination_wakes(&workspace, &parent, &events, None)
            .unwrap();
        supervisor.recover_parent_coordination(&workspace).unwrap();
        let state = host.coordination().read_state(&workspace).unwrap();
        let request = &state["agentRequests"][id];
        assert_eq!(request["responder"], "user");
        assert_eq!(request["revision"], 2);
        assert_eq!(request["escalationReason"], "coordination_wake_failed");
        assert!(request["linkedNativeGate"].is_null());
        assert!(!supervisor.has_due_coordination_wakes(&workspace, i64::MAX));
    }

    #[test]
    fn competing_parent_escalations_publish_one_card_revision() {
        let home = tempfile::tempdir().unwrap();
        let workspace_path = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "0.1.0-test", Some(2)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace_path.path(), Some("Decision Race"))
            .unwrap();
        let workspace = entry.workspace_id;
        let parent = profile.agent_conversation_id.unwrap();
        host.ensure_lease(&workspace).unwrap();
        let supervisor = host.supervisor();
        let plan = json!({
            "planId":"race-plan","conversationId":"race-worker","title":"Race test","status":"accepted","updatedAt":now_iso(),
            "delegationOrigin":{"workspaceId":workspace,"parentConversationId":parent,
                "workerConversationId":"race-worker","sessionId":"race-session","executionGeneration":"race-execution",
                "depth":1,"phase":"running","readOnly":true},
            "runner":{"status":"blocked","blockedReason":"waiting_parent_agent"},
        });
        supervisor.save_plan_json(&plan).unwrap();
        let bound = binding(&plan, None).unwrap();
        let row = host
            .coordination()
            .commit_parent_coordination(transaction(
                bound,
                Command::Question {
                    call_id: "question".into(),
                    legacy_request_id: None,
                    checkpoint_ref: "checkpoint".into(),
                    payload: validate_parent_question(
                        json!({"question":"Which user preference applies?"}),
                    )
                    .unwrap(),
                    max_rounds: MAX_PARENT_QA_ROUNDS,
                    answer_observed_without_progress: false,
                },
            ))
            .unwrap();
        let input = EscalateWorkerQuestion {
            request_id: row["requestId"].as_str().map(str::to_owned),
            source_notice_id: None,
            expected_revision: 1,
            reason: CoordinationEscalationReason::ProductAmbiguity,
            parent_rationale: "The input has no preference.".into(),
            recommended_option_id: None,
            question: None,
            options: None,
        };
        let barrier = std::sync::Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let run = || {
                barrier.wait();
                supervisor.escalate_worker_question(&workspace, &parent, input.clone())
            };
            let first = scope.spawn(run);
            let second = scope.spawn(run);
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(
            results.iter().filter(|result| result.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert_eq!(
            results.into_iter().find_map(Result::err).unwrap().code,
            "coordination_request_stale"
        );
        let state = host.coordination().read_state(&workspace).unwrap();
        let rows = state["agentRequests"].as_object().unwrap();
        assert_eq!(rows.len(), 1);
        let persisted = rows.values().next().unwrap();
        assert_eq!(persisted["responder"], "user");
        assert_eq!(persisted["revision"], 2);
        assert!(persisted["decisionCard"].is_object());
        host.close();
    }
}

#[cfg(test)]
pub(crate) mod thread_tests;
