use super::*;
use crate::{NativeProjectHost, SpawnSessionRequest};
use peer_protocol::{
    ConversationDispatchPhase, ConversationExecutionPhase,
    runtime_harness::{ContextHandoffPack, RuntimeKind, WorkerRuntimeSpec},
};
use peer_runtime::context_handoff::build_context_handoff;
use peer_store::ConversationStore;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeHandoffInput {
    pub target_runtime: WorkerRuntimeSpec,
    pub instruction: Option<String>,
    pub operation_id: Option<String>,
}

fn guard_runs(runs: &[Value]) -> Result<()> {
    if runs.iter().any(|run| run["state"] == "unknown") {
        return Err(MatterError::Rejected("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
    }
    if !runs.is_empty() {
        return Err(MatterError::Rejected("HANDOFF_BLOCKED_ACTIVE_RUN"));
    }
    Ok(())
}

impl MatterService {
    pub fn handoff_runtime(
        &self,
        host: &NativeProjectHost,
        scope: &str,
        id: &str,
        input: RuntimeHandoffInput,
    ) -> Result<MatterCommit> {
        let instruction = input.instruction.as_deref().unwrap_or(
            "Continue the Matter using the settled handoff facts. Preserve existing effects and carry out the remaining work.",
        );
        validate_text(instruction, 3000)?;
        if !peer_runtime::context_handoff::admits_handoff_text(instruction) {
            return Err(MatterError::Rejected("HANDOFF_INSTRUCTION_UNAVAILABLE"));
        }
        let fingerprint = json!([
            "handoff_runtime",
            id,
            input.target_runtime,
            input.instruction
        ]);
        let operation = input
            .operation_id
            .clone()
            .unwrap_or_else(|| format!("handoff:{}", crate::sha256_json(&fingerprint)));
        let op = Operation {
            scope,
            id: &operation,
            actor: Actor::User,
            memory_refs: &[],
        };
        let registry = host
            .registry()
            .get(scope)
            .map_err(|error| MatterError::Rejected(error.code))?
            .ok_or(MatterStoreError::NotFound)?;
        let profile = host
            .profiles()
            .read_strict(scope)
            .map_err(|error| MatterError::Rejected(error.code))?
            .filter(crate::BotProfile::is_active)
            .ok_or(MatterStoreError::NotFound)?;
        let parent = profile
            .agent_conversation_id
            .ok_or(MatterStoreError::NotFound)?;
        let supervisor = host.supervisor();
        let mut prepared = None;
        let reserve = {
            let _transition = supervisor.transition_lock_for_matter()?;
            self.mutate(&op, &fingerprint, |tx| {
                if !host.holds_lease(scope) {
                    return Err(MatterError::Rejected("LEASE_REQUIRED"));
                }
                let mut doc = tx.get(id)?;
                require_active(&doc)?;
                let expected = current_versions(&doc);
                let latest = tx.runs(id, 0, 1, false)?.pop();
                let runs = tx.runs(id, 0, 101, true)?;
                guard_runs(&runs)?;
                if tx.has_unsettled_execution(id)? || unresolved_decision(&doc) || doc["needsYou"] == true {
                    return Err(MatterError::Rejected("HANDOFF_BLOCKED_ACTIVE_RUN"));
                }
                let source = latest.ok_or(MatterError::Rejected("HANDOFF_SOURCE_UNAVAILABLE"))?;
                let source_session = source["sessionId"].as_str().ok_or_else(invalid)?;
                let source_plan = supervisor.find_plan_by_session(scope, source_session)
                    .filter(|plan| plan["delegationOrigin"]["matterId"] == id
                        && plan["delegationOrigin"]["followUpEpoch"].as_u64().unwrap_or_default()
                            == source["followUpEpoch"].as_u64().unwrap_or_default())
                    .ok_or(MatterError::Rejected("HANDOFF_SOURCE_UNAVAILABLE"))?;
                for plan in supervisor.workspace_matter_plans(scope).into_iter()
                    .filter(|plan| plan["delegationOrigin"]["matterId"] == id)
                {
                    supervisor.guard_handoff_plan(&plan)
                        .map_err(|error| MatterError::Rejected(error.code))?;
                }
                supervisor.guard_handoff_plan(&source_plan)
                    .map_err(|error| MatterError::Rejected(error.code))?;
                self.guard_handoff_thread(id)?;
                let criteria = execution::criteria_from_brief(&doc)?;
                let source_identity = crate::session_projection::frozen_runtime_identity(&source_plan)
                    .ok_or(MatterError::Rejected("HANDOFF_SOURCE_UNAVAILABLE"))?;
                if source_identity["runtimeInstanceId"] == input.target_runtime.instance_id {
                    return Err(MatterError::Rejected("HANDOFF_RUNTIME_UNCHANGED"));
                }
                let attempt = source_identity["attemptId"].as_str().ok_or_else(invalid)?.to_owned();
                let mode = source["executionMode"].as_str().ok_or_else(invalid)?;
                let (execution_mode, read_only) = match mode {
                    "write" => ("write", false),
                    "read_only_review" => ("read_only_review", true),
                    "read_only_research" => ("read_only_research", true),
                    _ => return Err(invalid()),
                };
                supervisor.resolve_worker_selection(scope, Some(&input.target_runtime), read_only)
                    .map_err(MatterError::RuntimeRejected)?;
                let old_binding = &source_plan["deliveryBinding"];
                let target_repo = old_binding["repoKey"].as_str().map(str::to_owned);
                let handoff_commit = if old_binding["executionIsolation"] == "worktree" {
                    let snapshot = crate::worktree::candidate_worktree_revision(old_binding)
                        .filter(|revision| revision["clean"] == true)
                        .ok_or(MatterError::Rejected("HANDOFF_BLOCKED_WORKTREE_UNSETTLED"))?;
                    Some(snapshot["commit"].as_str().ok_or_else(invalid)?.to_owned())
                } else if execution_mode == "write" {
                    return Err(MatterError::Rejected("HANDOFF_BLOCKED_WORKTREE_UNSETTLED"));
                } else {
                    None
                };
                let report = supervisor.read_report(scope, source_session)
                    .map_err(|error| MatterError::Rejected(error.code))?;
                let decisions = tx.recent_activities(id, 32)?.into_iter()
                    .filter(|item| item.kind == "decision_answered" && item.actor_kind == "user")
                    .map(|item| item.body).collect();
                let mut links = vec![format!("peer-matter://{id}"), format!("peer-run://{source_session}/{attempt}")];
                if let Some(revision) = source["resultRevision"].as_str() {
                    links.push(format!("peer-run://{source_session}/{revision}"));
                }
                let pack = build_context_handoff(ContextHandoffPack {
                    pack_version: 0,
                    source_runtime_instance_id: source_identity["runtimeInstanceId"].as_str()
                        .ok_or_else(invalid)?.to_owned(),
                    source_runtime_kind: Some(parse::<RuntimeKind>(source_identity["runRuntimeKind"].clone())?),
                    source_attempt_id: Some(attempt),
                    matter_id: Some(id.to_owned()),
                    current_goal: doc["goal"].as_str().ok_or_else(invalid)?.to_owned(),
                    decisions,
                    touched_files: report.changed_files,
                    file_revisions: Default::default(),
                    recent_turns_summary: format!(
                        "Last Run finished as {}. Independent verification: {}. Its original report and result remain in Peer.",
                        report.summary.status, report.independent_verifier,
                    ),
                    open_questions: doc["doneMeans"].as_array().into_iter().flatten()
                        .filter(|criterion| criterion["status"].as_str().is_none_or(|status| status == "open"))
                        .filter_map(|criterion| criterion["text"].as_str().map(str::to_owned)).collect(),
                    source_links: links,
                }).map_err(MatterError::Rejected)?;
                let pack_bytes = serde_json::to_vec(&pack).map_err(|_| invalid())?.len();
                let activity = op.record(tx, &doc, "run_dispatched", "", json!({
                    "state":"requested", "targetRevision":expected.brief_revision,
                }))?;
                tx.enqueue(id, &activity.activity_id, "dispatch_run", &json!({
                    "briefRevision":expected.brief_revision, "executionMode":execution_mode,
                    "operationId":operation,
                    "runtimeHandoff":{
                        "sourceRuntimeInstanceId":pack.source_runtime_instance_id,
                        "sourceRuntimeKind":pack.source_runtime_kind,
                        "sourceAttemptId":pack.source_attempt_id, "sourceSessionId":source_session,
                        "targetRuntimeInstanceId":input.target_runtime.instance_id,
                        "handoffPackBytes":pack_bytes,
                    },
                }))?;
                let intent = tx.dispatch_intent(id, &activity.activity_id)?
                    .ok_or(MatterStoreError::Unavailable)?;
                if !tx.set_intent_state(intent.id, "pending", "dispatched")? {
                    return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
                }
                let request = SpawnSessionRequest {
                    workspace_id: scope.to_owned(),
                    workspace_path: registry.real_path.clone().into(),
                    parent_conversation_id: parent.clone(),
                    anchor_message_ids: vec![operation.clone()],
                    input_id: operation.clone(),
                    surface: supervisor.surface_str().to_owned(),
                    title: doc["title"].as_str().ok_or_else(invalid)?.chars().take(60).collect(),
                    brief: format!("Matter goal: {}\n\n{instruction}", pack.current_goal)
                        .chars().take(4000).collect(),
                    kind: if read_only { "research" } else { "code" }.into(),
                    read_only,
                    resource_tags: Vec::new(),
                    required_capabilities: Vec::new(),
                    success_criteria: criteria,
                    priority: "normal".into(),
                    depends_on: Vec::new(),
                    supersedes: None,
                    objective_id: None,
                    isolation: if handoff_commit.is_some() { "worktree" } else { "auto" }.into(),
                    target_repo,
                    base_ref: None,
                    runtime_spec: Some(input.target_runtime.clone()),
                    worker_model_selection: Value::Null,
                };
                let binding = RunBinding {
                    matter_id: id.to_owned(), operation_id: operation.clone(),
                    brief_revision: expected.brief_revision.ok_or_else(invalid)?,
                    execution_mode,
                    review_commit: None,
                    context_handoff: Some(pack),
                    handoff_commit,
                };
                prepared = Some((request, binding, intent.id, activity.activity_id.clone()));
                bump(&mut doc, true);
                tx.replace(id, expected, &doc)?;
                Ok(receipt(&doc, &activity))
            })?
        };
        if reserve.replay {
            return if reserve.receipt["runId"].is_string() {
                Ok(reserve)
            } else {
                Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"))
            };
        }
        let (request, binding, intent, activity) = prepared.ok_or_else(invalid)?;
        let (brief_revision, mode) = (binding.brief_revision, binding.execution_mode);
        if !host.holds_lease(scope) {
            self.store.write(scope, |tx| -> Result<()> {
                tx.set_intent_state(intent, "dispatched", "settled")?;
                Ok(())
            })?;
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        let summary = match supervisor.spawn_matter_session(request, binding, true, None) {
            Ok(summary) => summary,
            Err(error) => {
                self.store.write(scope, |tx| -> Result<()> {
                    tx.set_intent_state(intent, "dispatched", "unknown")?;
                    Ok(())
                })?;
                return Err(MatterError::Rejected(error.code));
            }
        };
        let plan = supervisor
            .find_plan_by_session(scope, &summary.session_id)
            .ok_or(MatterStoreError::NotFound)?;
        let run = execution::run_fact(&plan, &summary, mode, brief_revision);
        self.finish_dispatch(scope, &operation, id, intent, &activity, &run)
    }

    fn guard_handoff_thread(&self, id: &str) -> Result<()> {
        if let Some(execution) = ConversationStore::new(&self.home)
            .read_conversation_execution(id)
            .map_err(|_| MatterStoreError::Unavailable)?
            && !execution.permits_new_run()
        {
            let unknown = execution.phase == ConversationExecutionPhase::RecoveryRequired
                || execution.unknown_usage
                || execution
                    .pending_tools
                    .iter()
                    .any(|tool| tool.phase == ConversationDispatchPhase::OutcomeUnknown);
            return Err(MatterError::Rejected(if unknown {
                "HANDOFF_BLOCKED_UNKNOWN_OUTCOME"
            } else {
                "HANDOFF_BLOCKED_ACTIVE_RUN"
            }));
        }
        Ok(())
    }
}
