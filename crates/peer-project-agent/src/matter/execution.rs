use super::*;
use crate::{SessionSupervisor, WorkSessionReport};
use std::path::PathBuf;

pub(super) struct DeliveryFact {
    report: WorkSessionReport,
    plan: Value,
    artifacts: Vec<Value>,
}

pub(super) fn verified_delivery(
    home: &Path,
    supervisor: &SessionSupervisor,
    scope: &str,
    request: &DeliveryRequest,
) -> Result<Option<DeliveryFact>> {
    validate_text(&request.summary, MAX_TEXT)?;
    let (session, epoch) = match (&request.session_id, request.follow_up_epoch) {
        (Some(session), Some(epoch)) => (session, epoch),
        (None, None) => return Ok(None),
        _ => return Err(invalid()),
    };
    validate_key(session)?;
    let unavailable = || MatterError::Rejected("DELIVERY_EVIDENCE_REQUIRED");
    let report = supervisor
        .read_report(scope, session)
        .map_err(|_| unavailable())?;
    let plan = supervisor
        .find_plan_by_session(scope, session)
        .ok_or_else(unavailable)?;
    if !report.summary.accepted
        || report.summary.follow_up_epoch.unwrap_or_default() != epoch
        || plan["updatedAt"] != report.summary.updated_at
        || report.evidence_refs.is_empty()
        || report.evidence_refs.len() > 100
    {
        return Err(unavailable());
    }
    let indexed = peer_store::EvidenceIndexStore::new(home)
        .find(&report.evidence_refs, None)
        .map_err(|_| unavailable())?;
    let mut seen = HashSet::new();
    let mut artifacts = Vec::new();
    for row in &indexed {
        let owner = &row["conversationId"];
        if row["planId"] != plan["planId"]
            && ![
                &plan["conversationId"],
                &plan["delegationOrigin"]["workerConversationId"],
                &plan["delegationOrigin"]["verifierConversationId"],
            ]
            .contains(&owner)
        {
            continue;
        }
        for reference in row["artifactRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if crate::memory_secret_reason(reference).is_none() && seen.insert(reference) {
                artifacts.push(json!({"ref":reference,"evidenceRef":row["evidenceRef"]}));
                if artifacts.len() == 20 {
                    break;
                }
            }
        }
        if artifacts.len() == 20 {
            break;
        }
    }
    Ok(Some(DeliveryFact {
        report,
        plan,
        artifacts,
    }))
}

pub(super) fn authorize_delivery(
    tx: &MatterRead<'_>,
    doc: &Value,
    request: &DeliveryRequest,
    fact: Option<DeliveryFact>,
) -> Result<Value> {
    let id = matter_id(doc)?;
    let done: DoneMeans = parse(doc["doneMeans"].clone())?;
    let Some(fact) = fact else {
        let DoneMeans::Items(items) = &done else {
            return Err(MatterError::Rejected("DELIVERY_EVIDENCE_REQUIRED"));
        };
        if items.is_empty()
            || items.iter().any(|item| {
                item.status != CriterionStatus::Waived || item.waiver_receipt_ref.is_none()
            })
        {
            return Err(MatterError::Rejected("DELIVERY_EVIDENCE_REQUIRED"));
        }
        return Ok(json!({
            "summary":request.summary,"deliveredAt":now(),"briefRevision":doc["briefRevision"],
            "targetVersion":doc["briefRevision"],"commit":null,"evidenceRefs":[],"artifacts":[],
            "waiverReceiptRefs":items.iter().filter_map(|item|item.waiver_receipt_ref.as_deref()).collect::<Vec<_>>(),
        }));
    };
    let epoch = request.follow_up_epoch.ok_or_else(invalid)?;
    let run = tx.run(
        id,
        request.session_id.as_deref().ok_or_else(invalid)?,
        epoch,
    )?;
    if run["state"] != "settled"
        || run["briefRevision"] != doc["briefRevision"]
        || doc["reopenedAt"]
            .as_str()
            // Older projections stored the lifetime of the plan. The accepted
            // plan is the authority for the verified epoch, even before refresh.
            .is_some_and(|at| run_started_at(&fact.plan, epoch).is_none_or(|started| started < at))
    {
        return Err(MatterError::Rejected("DELIVERY_EVIDENCE_STALE"));
    }
    let evidence: HashSet<_> = fact.report.evidence_refs.iter().cloned().collect();
    let checks: Vec<(&str, &str)> = match &done {
        DoneMeans::Text(text) => vec![("matter", text)],
        DoneMeans::Items(items) => items
            .iter()
            .filter(|item| item.status != CriterionStatus::Waived)
            .map(|item| (item.id.as_str(), item.text.as_str()))
            .collect(),
    };
    for (id, description) in checks {
        if !fact.plan["successCriteria"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|criterion| criterion["id"] == id && criterion["description"] == description)
            || (!crate::acceptance::criterion_verified_by_independent_report(
                &fact.plan, id, &evidence,
            ) && !fact.plan["modelReviews"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|review| {
                    review["criterionId"] == id
                        && review["passed"] == true
                        && review["evidenceRefs"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .any(|reference| evidence.contains(reference))
                }))
        {
            return Err(MatterError::Rejected("DELIVERY_CRITERION_UNVERIFIED"));
        }
    }
    let receipt = &fact.plan["resultAcceptance"];
    if !matches!(fact.report.verdict_outcome.as_str(), "verified" | "passed")
        && fact.report.summary.accepted_by.as_deref() != Some("user")
    {
        return Err(MatterError::Rejected("DELIVERY_EVIDENCE_REQUIRED"));
    }
    let artifacts: Vec<_> = fact
        .artifacts
        .into_iter()
        .map(|mut artifact| {
            artifact["git"] = run["git"].clone();
            artifact["targetVersion"] = fact.plan["updatedAt"].clone();
            artifact
        })
        .collect();
    Ok(json!({
        "summary":request.summary, "deliveredAt":now(), "sessionId":request.session_id,
        "followUpEpoch":request.follow_up_epoch, "briefRevision":doc["briefRevision"],
        "targetVersion":fact.plan["updatedAt"], "commit":fact.plan["deliveryHandoff"]["commitSha"],
        "git":run["git"], "evidenceRefs":fact.report.evidence_refs, "artifacts":artifacts,
        "trust": if matches!(fact.report.verdict_outcome.as_str(), "verified" | "passed") { "verified" } else { "stated" },
        "acceptance":receipt,
    }))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimSession {
    pub session_id: String,
    pub matter_id: Option<String>,
    pub brief: Option<Brief>,
    pub revision: Option<u64>,
}

impl MatterService {
    pub fn claim_legacy_session(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        operation_id: &str,
        claim: ClaimSession,
    ) -> Result<MatterCommit> {
        validate_key(&claim.session_id)?;
        let op = Operation {
            scope,
            id: operation_id,
            actor: Actor::User,
            memory_refs: &[],
        };
        // Read the original host fact before opening the Matter writer transaction.
        let plan = supervisor.find_plan_by_session(scope, &claim.session_id);
        self.mutate(&op, &json!(["claim", claim]), |tx| {
            let plan = plan.as_ref().ok_or(MatterStoreError::NotFound)?;
            if tx.session_owner(&claim.session_id)?.is_some() {
                return Err(MatterStoreError::SessionOwned.into());
            }
            let (mut doc, existing) = match (&claim.matter_id, &claim.brief, claim.revision) {
                (Some(id), None, Some(revision)) => {
                    let versions = MatterVersions { revision, brief_revision: None };
                    (checked(tx, id, versions)?, Some(versions))
                }
                (None, Some(brief), None) => {
                    let (doc, _) = op.create(tx, brief, json!({
                        "kind":"legacy_session", "ref":claim.session_id,
                    }))?;
                    (doc, None)
                }
                _ => return Err(invalid()),
            };
            let origin = &plan["delegationOrigin"];
            let epoch = origin["followUpEpoch"].as_u64().unwrap_or_default();
            let id = matter_id(&doc)?.to_owned();
            if !matches!(supervisor.list_sessions(scope).iter()
                .find(|session| session.session_id == claim.session_id)
                .map(|session| session.status.as_str()),
                Some("accepted" | "result_ready" | "cancelled" | "failed" | "superseded"))
            {
                return Err(MatterError::Rejected("SESSION_NOT_SETTLED"));
            }
            let run = json!({
                "sessionId":claim.session_id, "followUpEpoch":epoch, "role":"worker",
                "state":"settled", "executionMode": if origin["readOnly"] == true { "read_only_review" } else { "write" },
                "briefRevision":null,
                "supersedesSessionId":origin["supersedes"],"startedAt":run_started_at(plan, epoch),
                "endedAt":plan["updatedAt"], "git":git_lineage(plan),
            });
            tx.link_run(&id, &claim.session_id, epoch, &run)?;
            let activity = op.record(tx, &doc, "session_claimed", "", json!({
                "sessionId":claim.session_id,"followUpEpoch":epoch,
                "planId":plan["planId"],"originalSource":origin["anchorMessageId"],
            }))?;
            if let Some(versions) = existing {
                bump(&mut doc, true);
                tx.replace(&id, versions, &doc)?;
            }
            Ok(receipt(&doc, &activity))
        })
    }
}

/// Only persisted binding facts are candidates. Missing or unverifiable fields
/// stay null. In particular the workspace HEAD is never a substitute for a base.
fn git_lineage(plan: &Value) -> Value {
    let binding = &plan["deliveryBinding"];
    let pair = binding["worktreePath"]
        .as_str()
        .zip(binding["targetWorkspacePath"].as_str())
        .and_then(|(worktree, target)| {
            Some((
                PathBuf::from(worktree).canonicalize().ok()?,
                PathBuf::from(target).canonicalize().ok()?,
            ))
        });
    if binding["executionIsolation"] == "worktree"
        && let Some((worktree, target)) = pair
        && worktree != target
        && crate::worktree::verify_bound_worktree(&worktree, &target, binding["branch"].as_str())
    {
        return json!({
            "repo":crate::worktree::repository_root(&target),
            "baseBranch":binding["targetBranch"], "baseSha":binding["baselineCommit"],
            "taskBranch":binding["branch"],"isolation":"worktree",
        });
    }
    let main_repo = (binding["executionIsolation"] == "none")
        .then(|| {
            binding["targetWorkspacePath"]
                .as_str()
                .and_then(|target| crate::worktree::repository_root(Path::new(target)))
        })
        .flatten();
    json!({
        "repo":main_repo,"baseBranch":null,"baseSha":null,"taskBranch":null,
        "isolation":if main_repo.is_some() { Some("main_workspace") } else if binding["executionIsolation"] == "none" { Some("none") } else { None },
    })
}

#[derive(Clone)]
pub(crate) struct RunBinding {
    pub(crate) matter_id: String,
    pub(crate) operation_id: String,
    pub(crate) brief_revision: u64,
    pub(crate) execution_mode: &'static str,
    pub(crate) review_commit: Option<String>,
}

impl RunBinding {
    pub(crate) fn apply(&self, origin: &mut Value) {
        origin["matterId"] = json!(self.matter_id);
        origin["matterThreadConversationId"] = json!(self.matter_id);
        origin["matterDispatchOperation"] = json!(self.operation_id);
        origin["matterBriefRevision"] = json!(self.brief_revision);
        origin["matterExecutionMode"] = json!(self.execution_mode);
    }

    pub(crate) fn from_previous(origin: &Value, git: &Value) -> Option<Self> {
        let mode: ExecutionMode = parse(origin["matterExecutionMode"].clone()).ok()?;
        Some(Self {
            matter_id: origin["matterId"].as_str()?.to_owned(),
            operation_id: origin["matterDispatchOperation"].as_str()?.to_owned(),
            brief_revision: origin["matterBriefRevision"].as_u64()?,
            execution_mode: mode.as_str(),
            review_commit: (git["readOnlyReview"] == true)
                .then(|| git["baselineCommit"].as_str().map(str::to_owned))
                .flatten(),
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ExecutionMode {
    Write,
    ReadOnlyReview,
    ReadOnlyResearch,
}

impl ExecutionMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::ReadOnlyReview => "read_only_review",
            Self::ReadOnlyResearch => "read_only_research",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Dispatch {
    execution_mode: ExecutionMode,
    instruction: String,
    #[serde(default)]
    required_capabilities: Vec<String>,
    session_id: Option<String>,
    expected_epoch: Option<u64>,
    review_commit: Option<String>,
}

fn ensure_concurrency(runs: &[Value], request: &Dispatch) -> Result<()> {
    if request.execution_mode == ExecutionMode::ReadOnlyResearch {
        return Ok(());
    }
    let opposing = match request.execution_mode {
        ExecutionMode::Write => ExecutionMode::ReadOnlyReview,
        _ => ExecutionMode::Write,
    };
    for run in runs {
        if run["executionMode"] == request.execution_mode.as_str()
            || run["state"] == "unknown"
            || (run["executionMode"] == opposing.as_str()
                && (run["git"]["isolation"] != "worktree"
                    || run["liveIsolationLost"] == true
                    || (request.execution_mode == ExecutionMode::ReadOnlyReview
                        && request.review_commit.is_none())))
        {
            return Err(MatterError::Rejected("EXECUTION_CONFLICT"));
        }
    }
    Ok(())
}

impl MatterService {
    pub(super) fn dispatch_run(
        &self,
        supervisor: &SessionSupervisor,
        state: &mut crate::provider::TurnExecutionState,
        op: &Operation<'_>,
        id: &str,
        versions: MatterVersions,
        request: Dispatch,
    ) -> Result<MatterCommit> {
        validate_text(&request.instruction, 3000)?;
        if state.current_input_anchors.is_empty() {
            return Err(MatterError::Rejected("CURRENT_USER_REQUIRED"));
        }
        if request.session_id.is_some() != request.expected_epoch.is_some()
            || request.required_capabilities.len() > 24
            || (request.review_commit.is_some()
                && request.execution_mode != ExecutionMode::ReadOnlyReview)
        {
            return Err(invalid());
        }
        let profile = crate::BotProfileStore::new(&self.home)
            .read(op.scope)
            .filter(crate::BotProfile::is_active)
            .ok_or(MatterError::Rejected("NOT_FOUND"))?;
        let parent = profile
            .agent_conversation_id
            .as_deref()
            .ok_or(MatterError::Rejected("NOT_FOUND"))?;
        self.ensure_thread(op.scope, id, parent)
            .map_err(|_| MatterError::Rejected("MATTER_THREAD_UNAVAILABLE"))?;
        let mut criteria = Vec::new();
        let reserve = self.mutate(op, &json!(["dispatch",id,versions.revision,request]), |tx| {
            let mut doc = checked(tx, id, versions)?;
            require_active(&doc)?;
            if doc["needsYou"] == true || tx.has_dispatch_intent(id)? {
                return Err(MatterError::Rejected("SETTLEMENT_PENDING"));
            }
            if let Some(session) = &request.session_id {
                let run = tx.run(id, session, request.expected_epoch.ok_or_else(invalid)?)?;
                if run["state"] != "settled" || run["executionMode"] != request.execution_mode.as_str()
                    || run["briefRevision"] != doc["briefRevision"]
                {
                    return Err(MatterError::Rejected("EXECUTION_CONFLICT"));
                }
            } else {
                criteria = criteria_from_brief(&doc)?;
            }
            ensure_concurrency(&tx.runs(id, 0, 100, true)?, &request)?;
            let activity = op.record(tx, &doc, "run_dispatched", "", json!({
                "state":"requested", "targetRevision":doc["briefRevision"],
            }))?;
            tx.enqueue(id, &activity.activity_id, "dispatch_run", &json!({
                "briefRevision":doc["briefRevision"], "executionMode":request.execution_mode,
                "operationId":op.id, "sessionId":request.session_id, "expectedEpoch":request.expected_epoch,
            }))?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            Ok(receipt(&doc, &activity))
        })?;
        if reserve.replay {
            if reserve.receipt["rejection"] == "EXECUTION_CRITERIA_LIMIT" {
                return Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"));
            }
            if reserve.receipt["run"].is_null() {
                return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
            }
            return Ok(reserve);
        }
        let doc = self.read(op.scope, |read| {
            Ok(read.ok_or(MatterStoreError::NotFound)?.get(id)?)
        })?;
        let brief_revision = doc["briefRevision"].as_u64().ok_or_else(invalid)?;
        let activity_id = reserve.receipt["activityId"].as_str().ok_or_else(invalid)?;
        let intent = self.store.write(op.scope, |tx| -> Result<_> {
            let intent = tx
                .dispatch_intent(id, activity_id)?
                .ok_or(MatterStoreError::NotFound)?;
            if !tx.set_intent_state(intent.id, "pending", "dispatched")?
                || doc["cancelSettling"] == true
            {
                return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
            }
            Ok(intent.id)
        })?;
        let binding = RunBinding {
            matter_id: id.to_owned(),
            operation_id: op.id.to_owned(),
            brief_revision,
            execution_mode: request.execution_mode.as_str(),
            review_commit: request.review_commit.clone(),
        };
        let effect = if let Some(session) = &request.session_id {
            supervisor
                .message_matter_session(
                    crate::MessageSessionRequest {
                        workspace_id: op.scope,
                        session_id: session,
                        text: &request.instruction,
                        intent: "followup",
                        expected_epoch: request.expected_epoch,
                        anchor_message_ids: state.current_input_anchors.clone(),
                        worker_model_selection: Some(state.worker_model_selection.clone()),
                        holds_lease: true,
                    },
                    binding,
                )
                .map(|sent| sent.summary)
        } else {
            let read_only = request.execution_mode != ExecutionMode::Write;
            let capabilities = if request.execution_mode == ExecutionMode::ReadOnlyResearch {
                vec!["local.web.search".to_owned(), "local.web.fetch".to_owned()]
            } else {
                request.required_capabilities.clone()
            };
            supervisor.spawn_matter_session(
                crate::SpawnSessionRequest {
                    workspace_id: op.scope.to_owned(),
                    workspace_path: state.workspace_path.clone(),
                    parent_conversation_id: parent.to_owned(),
                    anchor_message_ids: state.current_input_anchors.clone(),
                    input_id: state.current_input_id.clone(),
                    surface: supervisor.surface_str().to_owned(),
                    title: doc["title"]
                        .as_str()
                        .unwrap_or("Matter work")
                        .chars()
                        .take(60)
                        .collect(),
                    brief: worker_brief(&doc, &request.instruction),
                    kind: if request.execution_mode == ExecutionMode::ReadOnlyResearch {
                        "research"
                    } else {
                        "code"
                    }
                    .to_owned(),
                    read_only,
                    required_capabilities: capabilities,
                    success_criteria: criteria,
                    priority: "normal".to_owned(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: if read_only { "none" } else { "auto" }.to_owned(),
                    worker_model_selection: state.worker_model_selection.clone(),
                },
                binding,
            )
        };
        let summary = match effect {
            Ok(summary) => summary,
            Err(error) => {
                self.store.write(op.scope, |tx| -> Result<()> {
                    tx.set_intent_state(intent, "dispatched", "unknown")?;
                    Ok(())
                })?;
                return Err(MatterError::Rejected(error.code));
            }
        };
        let plan = supervisor
            .find_plan_by_session(op.scope, &summary.session_id)
            .ok_or(MatterStoreError::NotFound)?;
        let run = run_fact(
            &plan,
            &summary,
            request.execution_mode.as_str(),
            brief_revision,
        );
        let result = self.finish_dispatch(op.scope, op.id, id, intent, activity_id, &run)?;
        if request.session_id.as_deref() == Some(&summary.session_id) {
            state.messaged_session_ids.push(summary.session_id);
        } else {
            state.spawned_session_ids.push(summary.session_id);
        }
        Ok(result)
    }

    pub(super) fn finish_dispatch(
        &self,
        scope: &str,
        operation: &str,
        id: &str,
        intent: i64,
        activity: &str,
        run: &Value,
    ) -> Result<MatterCommit> {
        let op = Operation {
            scope,
            id: operation,
            actor: Actor::Host,
            memory_refs: &[],
        };
        self.store.write(scope, |tx| {
            let mut doc = tx.get(id)?;
            let versions = current_versions(&doc);
            let session = run["sessionId"].as_str().ok_or_else(invalid)?;
            let epoch = run["followUpEpoch"].as_u64().ok_or_else(invalid)?;
            tx.link_run(id, session, epoch, run)?;
            if !tx.set_intent_state(intent, "dispatched", "settled")?
                && !tx.set_intent_state(intent, "unknown", "settled")?
            {
                return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
            }
            if run["state"] == "running" && doc["cancelSettling"] != true {
                set_state(&mut doc, Status::InProgress, None)?;
            }
            let confirmed = op.record(tx, &doc, "run_dispatched", "", json!({
                "reservationActivityId":activity,"run":run,"targetRevision":run["briefRevision"],
            }))?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            let mut result = receipt(&doc, &confirmed);
            result["run"] = run.clone();
            tx.replace_operation_receipt(operation, id, &result)?;
            Ok(MatterCommit {
                receipt: result,
                replay: false,
            })
        })
    }
}

fn criteria_from_brief(doc: &Value) -> Result<Vec<crate::SpawnCriterion>> {
    let done: DoneMeans = parse(doc["doneMeans"].clone())?;
    let criteria = match done {
        DoneMeans::Text(text) => vec![("matter".to_owned(), text)],
        DoneMeans::Items(items) => items
            .into_iter()
            .filter(|item| item.status != CriterionStatus::Waived)
            .map(|item| (item.id, item.text))
            .collect(),
    };
    if !(1..=8).contains(&criteria.len()) {
        return Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"));
    }
    Ok(criteria
        .into_iter()
        .map(|(id, description)| crate::SpawnCriterion {
            id: Some(id),
            kind: "model_review".to_owned(),
            description,
            command: None,
            path: None,
            expect: None,
        })
        .collect())
}

pub(super) fn rejected_initial_dispatch(doc: &Value, payload: &Value) -> bool {
    payload.get("sessionId") == Some(&Value::Null)
        && payload.get("expectedEpoch") == Some(&Value::Null)
        && payload["briefRevision"].is_number()
        && doc["briefRevision"] == payload["briefRevision"]
        && matches!(
            criteria_from_brief(doc),
            Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"))
        )
}

fn run_started_at(plan: &Value, epoch: u64) -> Option<&str> {
    let Some(previous) = epoch.checked_sub(1) else {
        return plan["createdAt"].as_str();
    };
    // Checkpoint reuse archives the previous epoch at the exact instant the
    // successor is queued. This is recorded even on plans written before Matter.
    plan["delegationOrigin"]["followUpHistory"]
        .as_array()?
        .iter()
        .find(|entry| entry["epoch"].as_u64() == Some(previous))?["archivedAt"]
        .as_str()
}

fn worker_brief(doc: &Value, instruction: &str) -> String {
    let text = format!(
        "Matter goal: {}\nConstraints: {}\n\n{instruction}",
        doc["goal"].as_str().unwrap_or_default(),
        doc["constraints"]
    );
    text.chars().take(4000).collect()
}

pub(super) fn run_fact(
    plan: &Value,
    summary: &crate::WorkSessionSummary,
    mode: &str,
    brief_revision: u64,
) -> Value {
    let phase = summary.phase.as_str();
    let state = match (summary.status.as_str(), phase) {
        ("awaiting_outcome" | "interrupted", _) => "unknown",
        ("stopping", _) => "stopping",
        (
            "result_ready"
            | "accepted"
            | "failed"
            | "cancelled"
            | "superseded"
            | "verification_failed",
            _,
        ) => "settled",
        ("waiting_user" | "waiting_agent" | "awaiting_approval" | "paused", _) => "waiting",
        (_, "queued") => "queued",
        _ => "running",
    };
    let epoch = summary.follow_up_epoch.unwrap_or_default();
    json!({
        "sessionId":summary.session_id,"followUpEpoch":epoch,
        "role":"worker","executionMode":mode,"state":state,"hostStatus":summary.status,
        "approvalId":summary.approval_id,
        "startedAt":run_started_at(plan, epoch),"endedAt": if state == "settled" { plan["updatedAt"].clone() } else { Value::Null },
        "supersedesSessionId":plan["delegationOrigin"]["supersedes"],
        "git":git_lineage(plan), "briefRevision":brief_revision,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn invalid_execution_criteria_leave_no_reservation_and_recover_old_rejections() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Dispatch"))
            .unwrap();
        let scope = &entry.workspace_id;
        let parent = profile.agent_conversation_id.as_deref().unwrap();
        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "create",
                Brief {
                    title: "Run a checklist".into(),
                    goal: "Verify the result".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Items(
                        (0..9)
                            .map(|i| Criterion {
                                id: format!("check-{i}"),
                                text: format!("Check {i}"),
                                status: CriterionStatus::Open,
                                waiver_receipt_ref: None,
                            })
                            .collect(),
                    ),
                },
            )
            .unwrap();
        let id = matter_id(&opened.receipt).unwrap();
        let original = MatterVersions {
            revision: 1,
            brief_revision: Some(1),
        };
        let op = Operation {
            scope,
            id: "dispatch",
            actor: Actor::MainBot("input"),
            memory_refs: &[],
        };
        let request = || Dispatch {
            execution_mode: ExecutionMode::Write,
            instruction: "Run the checks".into(),
            required_capabilities: vec![],
            session_id: None,
            expected_epoch: None,
            review_commit: None,
        };
        let reject = || {
            service.dispatch_run(
                host.supervisor(),
                &mut crate::provider::TurnExecutionState {
                    current_input_anchors: vec!["input".into()],
                    workspace_path: workspace.path().to_owned(),
                    ..Default::default()
                },
                &op,
                id,
                original,
                request(),
            )
        };
        assert!(matches!(
            reject(),
            Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"))
        ));
        assert!(service.outbox(scope).unwrap().is_empty());
        let detail = || service.get(scope, id, &DetailPage::default()).unwrap();
        assert_eq!(detail()["matter"]["revision"], 1);
        assert!(host.supervisor().list_workspace_plans(scope).is_empty());

        // Recreate the previously persisted pre-effect reservation, with its original operation receipt.
        service.mutate(&op, &json!(["dispatch",id,original.revision,request()]), |tx| {
            let mut doc = tx.get(id)?;
            let activity = op.record(tx, &doc, "run_dispatched", "", json!({"state":"requested"}))?;
            tx.enqueue(id, &activity.activity_id, "dispatch_run", &json!({
                "briefRevision":1, "executionMode":"write", "operationId":op.id, "sessionId":null, "expectedEpoch":null,
            }))?;
            let intent = tx.dispatch_intent(id, &activity.activity_id)?.unwrap();
            assert!(tx.set_intent_state(intent.id, "pending", "dispatched")?);
            assert!(tx.set_intent_state(intent.id, "dispatched", "unknown")?);
            bump(&mut doc, true);
            tx.replace(id, original, &doc)?;
            Ok(receipt(&doc, &activity))
        }).unwrap();
        assert!(service.has_work(scope));
        let recovered = service.pump(host.supervisor(), scope, parent).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0]["rejection"], "EXECUTION_CRITERIA_LIMIT");
        assert_eq!(
            detail()["activities"].as_array().unwrap().last().unwrap()["payload"]["state"],
            "rejected"
        );
        assert!(!service.has_work(scope));
        assert!(
            service
                .pump(host.supervisor(), scope, parent)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            reject(),
            Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"))
        ));
        let cancelled = service
            .cancel(
                scope,
                "cancel",
                id,
                current_versions(&detail()["matter"]),
                "Stop",
            )
            .unwrap();
        assert_eq!(cancelled.receipt["status"], "cancelled");
    }

    #[test]
    fn real_worktree_allows_one_write_and_one_frozen_review() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init"]);
        git(&[
            "-c",
            "user.name=Matter Test",
            "-c",
            "user.email=matter@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "baseline",
        ]);
        let isolate = crate::worktree::GoalWorktreeAdapter::new(home.path(), None);
        let handle = isolate.prepare("write", &repo, None).unwrap();
        let actual = git_lineage(&json!({"deliveryBinding":{
            "executionIsolation":"worktree","targetWorkspacePath":repo,
            "worktreePath":handle.worktree_path,"branch":handle.branch,
            "targetBranch":handle.target_branch,"baselineCommit":handle.baseline_commit
        }}));
        assert_eq!(actual["isolation"], "worktree");
        assert_eq!(actual["baseSha"], handle.baseline_commit);
        let claimed = git_lineage(&json!({"deliveryBinding":{
            "executionIsolation":"worktree","targetWorkspacePath":repo,"worktreePath":repo,
            "branch":handle.branch,"baselineCommit":handle.baseline_commit
        }}));
        assert!(claimed["isolation"].is_null());
        let request = |mode, commit| Dispatch {
            execution_mode: mode,
            instruction: "Check changes".into(),
            required_capabilities: Vec::new(),
            session_id: None,
            expected_epoch: None,
            review_commit: commit,
        };
        let shared = json!({"executionMode":"write","state":"running","git":claimed});
        let review = request(
            ExecutionMode::ReadOnlyReview,
            Some(handle.baseline_commit.clone()),
        );
        assert!(ensure_concurrency(std::slice::from_ref(&shared), &review).is_err());
        assert!(
            ensure_concurrency(&[shared], &request(ExecutionMode::ReadOnlyResearch, None)).is_ok()
        );
        let isolated = json!({"executionMode":"write","state":"running","git":actual});
        assert!(ensure_concurrency(std::slice::from_ref(&isolated), &review).is_ok());
        assert!(ensure_concurrency(&[isolated], &request(ExecutionMode::Write, None)).is_err());
        let checkout = isolate
            .prepare_frozen_review("review", &repo, &handle.baseline_commit)
            .unwrap();
        assert_ne!(checkout.worktree_path, handle.worktree_path);
        assert_eq!(checkout.baseline_commit, handle.baseline_commit);
    }
}
