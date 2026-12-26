use super::{spec_files, *};
use crate::{NativeProjectHost, SpawnSessionRequest};
use peer_protocol::runtime_harness::{ContextHandoffPack, RuntimeKind, WorkerRuntimeSpec};
use peer_runtime::context_handoff::build_context_handoff;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeHandoffInput {
    pub target_runtime: WorkerRuntimeSpec,
    pub delivery_contract: Option<contract::DeliveryContract>,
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

type HandoffFacts = (
    bool,
    Option<Value>,
    Vec<Value>,
    bool,
    Option<bool>,
    Vec<Activity>,
);
enum HandoffSource<'a> {
    Writer(&'a MatterRead<'a>),
    Snapshot(Box<HandoffFacts>),
}
struct PreparedHandoff {
    pack: ContextHandoffPack,
    source_session: String,
    execution_mode: &'static str,
    read_only: bool,
    require_independent_verifier: bool,
    target_repo: Option<String>,
    handoff_commit: Option<String>,
    criteria: Vec<crate::SpawnCriterion>,
    target_fingerprint: String,
}

impl PreparedHandoff {
    fn preview(&self, doc: &Value) -> Result<Value> {
        let pack_bytes = serde_json::to_vec(&self.pack).map_err(|_| invalid())?.len();
        let token = crate::sha256_json(&json!([
            doc["revision"],
            self.pack,
            self.source_session,
            self.handoff_commit,
            self.target_fingerprint,
        ]));
        Ok(json!({
            "ok": true, "version": 1, "matterId":doc["matterId"], "revision":doc["revision"],
            "previewToken": token, "pack": self.pack, "handoffPackBytes":pack_bytes,
        }))
    }
}

impl MatterService {
    pub fn preview_runtime_handoff(
        &self,
        host: &NativeProjectHost,
        scope: &str,
        id: &str,
        target_runtime: &WorkerRuntimeSpec,
    ) -> Result<Value> {
        let supervisor = host.supervisor();
        let _transition = supervisor.transition_lock_for_matter()?;
        if !host.holds_lease(scope) {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        let ((doc, inputs), receipt) =
            self.projection_input(scope, peer_store::matter::MatterQuery::handoff(id))?;
        let preview = self
            .prepare_handoff(
                supervisor,
                HandoffSource::Snapshot(Box::new(inputs)),
                scope,
                id,
                &doc,
                target_runtime,
            )?
            .preview(&doc)?;
        Ok(receipt.adopt(preview)?)
    }

    fn prepare_handoff(
        &self,
        supervisor: &crate::SessionSupervisor,
        source_facts: HandoffSource<'_>,
        scope: &str,
        id: &str,
        doc: &Value,
        target_runtime: &WorkerRuntimeSpec,
    ) -> Result<PreparedHandoff> {
        match &source_facts {
            HandoffSource::Writer(tx) => crate::orchestration::workbench::guard_matter(tx, id)?,
            HandoffSource::Snapshot(facts) => {
                crate::orchestration::workbench::check_fence(facts.0)?
            }
        }
        require_active(doc)?;
        let (latest, unsettled) = match &source_facts {
            HandoffSource::Writer(tx) => {
                let latest = tx.runs(id, 0, 1, false)?.pop();
                guard_runs(&tx.runs(id, 0, 101, true)?)?;
                (latest, tx.has_unsettled_execution(id)?)
            }
            HandoffSource::Snapshot(facts) => {
                guard_runs(&facts.2)?;
                (facts.1.clone(), facts.3)
            }
        };
        if unsettled || unresolved_decision(doc) || doc["needsYou"] == true {
            return Err(MatterError::Rejected("HANDOFF_BLOCKED_ACTIVE_RUN"));
        }
        let source = latest.ok_or(MatterError::Rejected("HANDOFF_SOURCE_UNAVAILABLE"))?;
        let source_session = source["sessionId"].as_str().ok_or_else(invalid)?;
        let source_plan = supervisor
            .find_plan_by_session(scope, source_session)
            .filter(|plan| {
                plan["delegationOrigin"]["matterId"] == id
                    && plan["delegationOrigin"]["followUpEpoch"]
                        .as_u64()
                        .unwrap_or_default()
                        == source["followUpEpoch"].as_u64().unwrap_or_default()
            })
            .ok_or(MatterError::Rejected("HANDOFF_SOURCE_UNAVAILABLE"))?;
        for plan in supervisor
            .workspace_matter_plans(scope)
            .into_iter()
            .filter(|plan| plan["delegationOrigin"]["matterId"] == id)
        {
            supervisor
                .guard_handoff_plan(&plan)
                .map_err(|error| MatterError::Rejected(error.code))?;
        }
        supervisor
            .guard_handoff_plan(&source_plan)
            .map_err(|error| MatterError::Rejected(error.code))?;
        if let Some(unknown) = match &source_facts {
            HandoffSource::Writer(tx) => tx.blocking_task_command(id)?,
            HandoffSource::Snapshot(facts) => facts.4,
        } {
            return Err(MatterError::Rejected(if unknown {
                "HANDOFF_BLOCKED_UNKNOWN_OUTCOME"
            } else {
                "HANDOFF_BLOCKED_ACTIVE_RUN"
            }));
        }
        let criteria = execution::criteria_from_brief(doc)?;
        let source_identity = crate::session_projection::frozen_runtime_identity(&source_plan)
            .ok_or(MatterError::Rejected("HANDOFF_SOURCE_UNAVAILABLE"))?;
        if source_identity["runtimeInstanceId"] == target_runtime.instance_id {
            return Err(MatterError::Rejected("HANDOFF_RUNTIME_UNCHANGED"));
        }
        let attempt = source_identity["attemptId"]
            .as_str()
            .ok_or_else(invalid)?
            .to_owned();
        let mode = source["executionMode"].as_str().ok_or_else(invalid)?;
        let (execution_mode, read_only) = match mode {
            "write" => ("write", false),
            "read_only_review" => ("read_only_review", true),
            "read_only_research" => ("read_only_research", true),
            _ => return Err(invalid()),
        };
        let target = supervisor
            .resolve_worker_selection(scope, Some(target_runtime), read_only)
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
        let report = supervisor
            .read_report(scope, source_session)
            .map_err(|error| MatterError::Rejected(error.code))?;
        let decisions = match source_facts {
            HandoffSource::Writer(tx) => tx.recent_activities(id, 32)?,
            HandoffSource::Snapshot(facts) => facts.5,
        }
        .into_iter()
        .filter(|item| item.kind == "decision_answered" && item.actor_kind == "user")
        .map(|item| item.body)
        .collect();
        let mut links = vec![
            format!("peer-matter://{id}"),
            format!("peer-run://{source_session}/{attempt}"),
        ];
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
        Ok(PreparedHandoff {
            pack,
            source_session: source_session.to_owned(),
            execution_mode,
            read_only,
            require_independent_verifier: source_plan["delegationOrigin"]["requireIndependentVerifier"]
                == true,
            target_repo,
            handoff_commit,
            criteria,
            target_fingerprint: crate::sha256_json(&json!(target)),
        })
    }

    pub fn handoff_runtime(
        &self,
        host: &NativeProjectHost,
        scope: &str,
        id: &str,
        input: RuntimeHandoffInput,
        preview_token: Option<&str>,
    ) -> Result<MatterCommit> {
        self.handoff_runtime_checked(host, scope, id, input, preview_token, None)
    }
    pub fn handoff_runtime_checked(
        &self,
        host: &NativeProjectHost,
        scope: &str,
        id: &str,
        input: RuntimeHandoffInput,
        preview_token: Option<&str>,
        revision: Option<u64>,
    ) -> Result<MatterCommit> {
        let instruction = input.instruction.as_deref().unwrap_or(
            "Continue the Matter using the settled handoff facts. Preserve existing effects and carry out the remaining work.",
        );
        spec_files::validate_artifact_text(instruction, "instruction")?;
        if !peer_runtime::context_handoff::admits_handoff_text(instruction) {
            return Err(MatterError::Rejected("HANDOFF_INSTRUCTION_UNAVAILABLE"));
        }
        let mut fingerprint = json!([
            "handoff_runtime",
            id,
            input.target_runtime,
            input.instruction
        ]);
        if let Some(value) = input.delivery_contract {
            fingerprint
                .as_array_mut()
                .ok_or_else(invalid)?
                .push(json!(value));
        }
        if let Some(r) = revision {
            fingerprint
                .as_array_mut()
                .ok_or_else(invalid)?
                .push(json!({"revision":r}));
        } else if let Some(token) = preview_token {
            fingerprint
                .as_array_mut()
                .ok_or_else(invalid)?
                .push(json!(token));
        }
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
        // Replay before inspecting live state, publishing a spec or taking a
        // new preview. The preview is ephemeral and not part of the CLI key.
        let checked_preview = if let Some(revision) = revision {
            if let Some(commit) = self.require_query(
                scope,
                peer_store::matter::MatterQuery::replay(
                    &operation,
                    &json!([op.actor.name(), fingerprint]),
                ),
            )? {
                return Ok(commit);
            }
            let current = self.require_query(scope, peer_store::matter::MatterQuery::get(id))?;
            MatterWrite::verify(
                &current,
                MatterVersions {
                    revision,
                    brief_revision: None,
                },
            )?;
            let preview = self.preview_runtime_handoff(host, scope, id, &input.target_runtime)?;
            Some(
                preview["previewToken"]
                    .as_str()
                    .ok_or_else(invalid)?
                    .to_owned(),
            )
        } else {
            None
        };
        let preview_token = checked_preview.as_deref().or(preview_token);
        let current = self.require_query(scope, peer_store::matter::MatterQuery::get(id))?;
        let spec_path =
            spec_files::publish_spec(&self.home, scope, &current, instruction)?.relative_path;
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
        let parent = host
            .logical_main(&profile)
            .map_err(|e| MatterError::Rejected(e.code))?;
        let supervisor = host.supervisor();
        let mut prepared = None;
        let reserve = {
            let _transition = supervisor.transition_lock_for_matter()?;
            self.mutate(&op, &fingerprint, |tx| {
                if !host.holds_lease(scope) {
                    return Err(MatterError::Rejected("LEASE_REQUIRED"));
                }
                let mut doc = tx.get(id)?;
                self.admits_memory(&tx.memory_refs()?)?;
                if let Some(revision) = revision {
                    MatterWrite::verify(
                        &doc,
                        MatterVersions {
                            revision,
                            brief_revision: None,
                        },
                    )?;
                }
                let expected = current_versions(&doc);
                let prepared_handoff = self.prepare_handoff(
                    supervisor,
                    HandoffSource::Writer(tx),
                    scope,
                    id,
                    &doc,
                    &input.target_runtime,
                )?;
                let preview = prepared_handoff.preview(&doc)?;
                if preview_token.is_some_and(|token| preview["previewToken"] != token) {
                    return Err(MatterError::Rejected("HANDOFF_PREVIEW_STALE"));
                }
                let PreparedHandoff {
                    pack,
                    source_session,
                    execution_mode,
                    read_only,
                    require_independent_verifier,
                    target_repo,
                    handoff_commit,
                    criteria,
                    ..
                } = prepared_handoff;
                let mut frozen: contract::ExecutionContract =
                    match tx.execution_contract(&source_session)? {
                        Some(value) if !value.as_object().is_some_and(|m| m.is_empty()) => {
                            parse(value)?
                        }
                        _ => {
                            let mut legacy = if !read_only && handoff_commit.is_none() {
                                contract::ExecutionContract::root_orthogonal(
                                    contract::TaskKind::General,
                                    contract::AccessMode::WorkspaceWrite,
                                    contract::WorkspaceBinding::InPlace,
                                    contract::DeliveryContract::ConditionalFix,
                                    &operation,
                                )?
                            } else {
                                contract::ExecutionContract::root(
                                    read_only,
                                    if handoff_commit.is_some() {
                                        "worktree"
                                    } else {
                                        "none"
                                    },
                                    &operation,
                                )?
                            };
                            legacy.legacy_compat = true;
                            legacy
                        }
                    };
                let delivery = frozen.delivery();
                if input.delivery_contract.is_some_and(|d| d != delivery)
                    || read_only != frozen.read_only
                {
                    return Err(MatterError::Rejected("delivery_contract_frozen"));
                }
                frozen.delivery_contract = Some(delivery);
                frozen.validate_delivery(handoff_commit.is_some())?;
                let pack_bytes = preview["handoffPackBytes"].clone();
                let activity = op.record(
                    tx,
                    &doc,
                    "run_dispatched",
                    "",
                    json!({
                        "state":"requested", "targetRevision":expected.brief_revision,
                    }),
                )?;
                tx.request_dispatch(id, &activity.activity_id, &json!({
                    "briefRevision":expected.brief_revision, "executionMode":execution_mode,
                    "operationId":operation, "executionContract":frozen,
                    "runtimeHandoff":{
                        "sourceRuntimeInstanceId":pack.source_runtime_instance_id,
                        "sourceRuntimeKind":pack.source_runtime_kind,
                        "sourceAttemptId":pack.source_attempt_id, "sourceSessionId":source_session,
                        "targetRuntimeInstanceId":input.target_runtime.instance_id,
                        "handoffPackBytes":pack_bytes,
                    },
                }))?;
                let intent = tx
                    .dispatch_intent(id, &activity.activity_id)?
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
                    title: doc["title"]
                        .as_str()
                        .ok_or_else(invalid)?
                        .chars()
                        .take(60)
                        .collect(),
                    brief: spec_files::bounded_handoff_text(
                        &format!("Matter goal: {}\n\n{instruction}", pack.current_goal),
                        &spec_path,
                        spec_files::absolute_artifact(&self.home, id, &spec_path).as_deref(),
                    ),
                    kind: if read_only { "research" } else { "code" }.into(),
                    read_only,
                    resource_tags: Vec::new(),
                    required_capabilities: frozen.capability_ceiling.iter().cloned().collect(),
                    success_criteria: criteria,
                    priority: "normal".into(),
                    depends_on: Vec::new(),
                    supersedes: None,
                    objective_id: None,
                    isolation: if handoff_commit.is_some() {
                        "worktree"
                    } else {
                        "auto"
                    }
                    .into(),
                    target_repo,
                    base_ref: None,
                    runtime_spec: Some(input.target_runtime.clone()),
                    worker_model_selection: Value::Null,
                };
                let binding = RunBinding {
                    roster: None,
                    requested_contract: Some(frozen.clone()),
                    matter_id: id.to_owned(),
                    operation_id: operation.clone(),
                    brief_revision: expected.brief_revision.ok_or_else(invalid)?,
                    execution_mode,
                    review_commit: None,
                    context_handoff: Some(pack),
                    handoff_commit,
                    worker_title: peer_state_kernel::clean_worker_title_candidate(instruction),
                };
                prepared = Some((
                    request,
                    binding,
                    require_independent_verifier,
                    intent.id,
                    activity.activity_id.clone(),
                ));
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
        let (request, binding, require_verifier, intent, activity) =
            prepared.ok_or_else(invalid)?;
        let (brief_revision, mode) = (binding.brief_revision, binding.execution_mode);
        if !host.holds_lease(scope) {
            self.store.write(scope, |tx| -> Result<()> {
                tx.set_intent_state(intent, "dispatched", "settled")?;
                Ok(())
            })?;
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        let summary =
            match supervisor.spawn_matter_session(request, binding, require_verifier, None) {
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
        self.finish_dispatch(scope, &operation, id, intent, &activity, (&plan, &run))
    }
}
