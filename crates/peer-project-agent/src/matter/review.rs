//! Reviews bind the main Bot's semantic judgment to host-owned candidate facts.

use super::*;
use crate::{SessionSupervisor, acceptance};
use peer_protocol::project_matter::{
    MatterCriterionReview, MatterNonRunCandidate, MatterResultVersion, MatterReviewCandidate,
    MatterReviewStatus,
};
use peer_store::{ConversationStore, ToolProvenance};
use std::collections::BTreeMap;

fn stale() -> MatterError {
    MatterError::Rejected("DELIVERY_EVIDENCE_STALE")
}

fn unknown_evidence() -> MatterError {
    MatterError::Rejected("MATTER_EVIDENCE_UNAVAILABLE")
}

pub(super) fn result_revision(plan: &Value) -> &Value {
    plan["resultAcceptance"]["resultRevision"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map_or(&plan["workerResultRevision"], |_| {
            &plan["resultAcceptance"]["resultRevision"]
        })
}

pub(super) struct CandidateFacts {
    pub(super) version: Value,
    pub(super) plan: Option<Value>,
    pub(super) run: Value,
    rows: Vec<Value>,
}

impl CandidateFacts {
    fn refs(&self) -> HashSet<&str> {
        self.rows
            .iter()
            .filter_map(|row| row["evidenceRef"].as_str())
            .collect()
    }

    fn check_criterion(
        &self,
        tx: &MatterRead<'_>,
        doc: &Value,
        criterion: &Value,
        check: &MatterCriterionReview,
    ) -> Result<()> {
        validate_text(&check.summary, MAX_TEXT)?;
        let refs = self.refs();
        if check.evidence_refs.len() > 100
            || check.evidence_refs.iter().collect::<HashSet<_>>().len() != check.evidence_refs.len()
            || check
                .evidence_refs
                .iter()
                .any(|reference| !refs.contains(reference.as_str()))
        {
            return Err(unknown_evidence());
        }
        match check.status {
            MatterReviewStatus::Open if check.waiver_receipt_ref.is_none() => Ok(()),
            MatterReviewStatus::Waived => {
                let receipt_id = check
                    .waiver_receipt_ref
                    .as_deref()
                    .ok_or(MatterError::Rejected("USER_RECEIPT_REQUIRED"))?;
                let approval = tx
                    .decision_receipt(matter_id(doc)?, receipt_id)?
                    .filter(|row| row["answerOptionId"] == "approve")
                    .ok_or(MatterError::Rejected("USER_RECEIPT_REQUIRED"))?;
                let already_waived = criterion["status"] == "waived"
                    && criterion["waiverReceiptRef"] == receipt_id
                    && approval["targetBriefRevision"]
                        .as_u64()
                        .zip(doc["briefRevision"].as_u64())
                        .is_some_and(|(previous, current)| {
                            previous.checked_add(1) == Some(current)
                        });
                if (already_waived || approval["targetBriefRevision"] == doc["briefRevision"])
                    && approval["approveDoneMeans"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|item| {
                            item["id"] == criterion["id"]
                                && item["text"] == criterion["text"]
                                && item["status"] == "waived"
                        })
                {
                    return Ok(());
                }
                Err(MatterError::Rejected("USER_RECEIPT_REQUIRED"))
            }
            MatterReviewStatus::Met if check.waiver_receipt_ref.is_none() => {
                if check.evidence_refs.is_empty() {
                    return Err(unknown_evidence());
                }
                if let Some(plan) = &self.plan {
                    let indexed = check.evidence_refs.iter().cloned().collect();
                    let spec = plan["successCriteria"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|item| {
                            item["id"] == criterion["id"]
                                && item["description"] == criterion["text"]
                        })
                        .ok_or_else(stale)?;
                    let passed_independent = acceptance::criterion_verified_by_independent_report(
                        plan,
                        &check.criterion_id,
                        &indexed,
                    );
                    if !acceptance::independent_verifier_not_required(plan) && !passed_independent {
                        return Err(MatterError::Rejected("INDEPENDENT_VERIFICATION_REQUIRED"));
                    }
                    if !matches!(spec["kind"].as_str(), Some("model_review" | "manual"))
                        && !plan["criterionResults"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|item| {
                                item["criterionId"] == check.criterion_id
                                    && item["passed"] == true
                                    && acceptance::criterion_result_has_indexed_evidence(
                                        item, &indexed,
                                    )
                            })
                        && !passed_independent
                    {
                        return Err(MatterError::Rejected("MECHANICAL_VERIFICATION_REQUIRED"));
                    }
                }
                Ok(())
            }
            _ => Err(invalid()),
        }
    }
}

#[path = "browser_evidence.rs"]
mod browser_evidence;
mod closure;

impl MatterService {
    pub(super) fn save_review(
        &self,
        supervisor: &SessionSupervisor,
        op: &Operation<'_>,
        id: &str,
        versions: MatterVersions,
        request: &MatterReviewRequest,
    ) -> Result<MatterCommit> {
        if versions.brief_revision.is_none() || !(1..=16).contains(&request.criteria.len()) {
            return Err(invalid());
        }
        let _transition = supervisor.transition_lock_for_matter()?;
        self.mutate(op, &json!(["review", id, versions.revision, versions.brief_revision, request]), |tx| {
            let mut doc = checked(tx, id, versions)?;
            require_active(&doc)?;
            if tx.has_dispatch_intent(id)? {
                return Err(MatterError::Rejected("SETTLEMENT_PENDING"));
            }
            let facts = self.candidate_facts(supervisor, tx, &doc, &request.candidate, None)?;
            let previous = &doc["review"];
            let mut checks: BTreeMap<String, MatterCriterionReview> = if previous["candidateVersion"] == facts.version
                && previous["briefRevision"] == doc["briefRevision"] && previous["reopenedAt"] == doc["reopenedAt"]
            {
                let old: Vec<MatterCriterionReview> = parse(previous["criteria"].clone())?;
                old.into_iter().map(|check| (check.criterion_id.clone(), check)).collect()
            } else {
                BTreeMap::new()
            };
            let criteria = normalized_criteria(&parse(doc["doneMeans"].clone())?);
            let criteria = criteria.as_array().ok_or_else(invalid)?;
            let mut submitted = HashSet::new();
            for check in &request.criteria {
                validate_key(&check.criterion_id)?;
                if !submitted.insert(&check.criterion_id) {
                    return Err(invalid());
                }
                let criterion = criteria.iter().find(|item| item["id"] == check.criterion_id).ok_or_else(invalid)?;
                facts.check_criterion(tx, &doc, criterion, check)?;
                checks.insert(check.criterion_id.clone(), check.clone());
            }
            let ordered: Vec<_> = criteria.iter().filter_map(|item| checks.remove(item["id"].as_str()?)).collect();
            let review = json!({
                "reviewId":uuid::Uuid::new_v4().to_string(),"candidate":request.candidate,
                "candidateVersion":facts.version,"criteria":ordered,"briefRevision":doc["briefRevision"],
                "reopenedAt":doc["reopenedAt"],"reviewedAt":now(),"reviewedBy":op.actor.name(),
            });
            doc["review"] = review.clone();
            let activity = op.record(tx, &doc, "matter_reviewed", "", review)?;
            if let MatterReviewCandidate::Run(version) = &request.candidate
                && self.complete_review(supervisor, tx, &doc, None).is_ok()
            {
                let status = facts.plan.as_ref().map(|plan| supervisor.summarize(plan).status)
                    .unwrap_or_default();
                tx.notify_task(id, &activity.activity_id, &json!({
                    "wakeKind": if status == "accepted" { "matter_run_accepted" } else { "result_ready" },
                    "sessionId":version.session_id, "followUpEpoch":version.follow_up_epoch,
                    "deliveryRevision":version.result_revision, "status":status,
                }))?;
            }
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            Ok(receipt(&doc, &activity))
        })
    }

    fn candidate_facts(
        &self,
        supervisor: &SessionSupervisor,
        tx: &MatterRead<'_>,
        doc: &Value,
        candidate: &MatterReviewCandidate,
        live_plan: Option<&Value>,
    ) -> Result<CandidateFacts> {
        let id = matter_id(doc)?;
        let scope = doc["workspaceId"].as_str().ok_or_else(invalid)?;
        match candidate {
            MatterReviewCandidate::Run(version) => {
                validate_key(&version.session_id)?;
                validate_text(&version.result_revision, 160)?;
                let run = tx
                    .run(id, &version.session_id, version.follow_up_epoch)
                    .map_err(|_| stale())?;
                let plan = live_plan
                    .cloned()
                    .or_else(|| projection::run_plan_snapshot(tx, scope, &run))
                    .ok_or_else(stale)?;
                let origin = &plan["delegationOrigin"];
                if run["resultId"] != version.result_revision
                    || run["runId"] != plan["checkpointRun"]
                    || run["executionOutcome"] != "completed"
                    || run["attemptNo"] != origin["attemptNo"]
                    || !matches!(
                        run["verificationStatus"].as_str(),
                        Some("passed" | "skipped")
                    )
                    || (run["verificationStatus"] == "skipped"
                        && !acceptance::independent_verifier_not_required(&plan))
                    || !tx.current_result(id, &version.result_revision)?
                {
                    return Err(stale());
                }
                if run["state"] != "settled"
                    || run["briefRevision"] != doc["briefRevision"]
                    || origin["matterId"] != id
                    || origin["matterBriefRevision"] != doc["briefRevision"]
                    || origin["workspaceId"] != scope
                    || origin["sessionId"] != version.session_id
                    || origin["followUpEpoch"].as_u64().unwrap_or_default()
                        != version.follow_up_epoch
                    || result_revision(&plan) != &version.result_revision
                    || !matches!(
                        supervisor.summarize(&plan).status.as_str(),
                        "result_ready" | "accepted"
                    )
                    || doc["reopenedAt"].as_str().is_some_and(|at| {
                        execution::run_started_at(&plan, version.follow_up_epoch)
                            .is_none_or(|started| started <= at)
                    })
                    || plan["criterionResults"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|check| check["passed"] == false)
                {
                    return Err(stale());
                }
                let git_version = execution::candidate_git_version(&plan)?;
                let refs = result_evidence(&plan);
                let mut rows = self.plan_tool_rows(&plan, &refs)?;
                self.retain_positive_run_evidence(&plan, version, &mut rows)?;
                if git_version["clean"] == true {
                    rows.extend(self.frozen_review_evidence(
                        supervisor,
                        tx,
                        doc,
                        &plan,
                        &git_version,
                    )?);
                }
                Ok(CandidateFacts {
                    version: json!({"result":version,"git":git_version,"reviewRevision":plan["reviewRevision"]}),
                    plan: Some(plan),
                    run,
                    rows,
                })
            }
            MatterReviewCandidate::Other(MatterNonRunCandidate::Direct { evidence_refs }) => {
                if evidence_refs.is_empty()
                    || evidence_refs.len() > 100
                    || evidence_refs.iter().collect::<HashSet<_>>().len() != evidence_refs.len()
                    || !tx.runs(id, 0, 1, false)?.is_empty()
                    || doc["historyWithheld"] == true
                {
                    return Err(unknown_evidence());
                }
                let rows = self.direct_rows(doc, evidence_refs)?;
                Ok(CandidateFacts {
                    version: json!(candidate),
                    plan: None,
                    run: Value::Null,
                    rows,
                })
            }
            MatterReviewCandidate::Other(MatterNonRunCandidate::Waivers) => Ok(CandidateFacts {
                version: json!(candidate),
                plan: None,
                run: Value::Null,
                rows: vec![],
            }),
        }
    }

    fn frozen_review_evidence(
        &self,
        supervisor: &SessionSupervisor,
        tx: &MatterRead<'_>,
        doc: &Value,
        candidate: &Value,
        git: &Value,
    ) -> Result<Vec<Value>> {
        let scope = doc["workspaceId"].as_str().ok_or_else(invalid)?;
        let matter = matter_id(doc)?;
        let binding = &candidate["deliveryBinding"];
        let mut rows = Vec::new();
        for run in tx.runs(matter, 0, 100, false)? {
            if run["executionMode"] != "read_only_review"
                || run["state"] != "settled"
                || run["briefRevision"] != doc["briefRevision"]
                || run["sessionId"] == candidate["delegationOrigin"]["sessionId"]
            {
                continue;
            }
            let (Some(session), Some(epoch)) =
                (run["sessionId"].as_str(), run["followUpEpoch"].as_u64())
            else {
                continue;
            };
            let Some(plan) = projection::run_plan_snapshot(tx, scope, &run) else {
                continue;
            };
            let review = &plan["deliveryBinding"];
            let origin = &plan["delegationOrigin"];
            if origin["matterId"] != matter
                || origin["workspaceId"] != scope
                || origin["readOnly"] != true
                || origin["followUpEpoch"].as_u64().unwrap_or_default() != epoch
                || origin["matterBriefRevision"] != doc["briefRevision"]
                || review["readOnlyReview"] != true
                || review["baselineCommit"] != git["commit"]
                || review["repoCommonDir"] != binding["repoCommonDir"]
                || run["resultRevision"] != *result_revision(&plan)
                || !matches!(
                    supervisor.summarize(&plan).status.as_str(),
                    "result_ready" | "accepted"
                )
                || execution::candidate_git_version(&plan).is_err()
            {
                continue;
            }
            let Some(revision) = result_revision(&plan).as_str() else {
                continue;
            };
            let version = MatterResultVersion {
                session_id: session.to_owned(),
                follow_up_epoch: epoch,
                result_revision: revision.to_owned(),
            };
            let mut indexed = self.plan_tool_rows(&plan, &result_evidence(&plan))?;
            self.retain_positive_run_evidence(&plan, &version, &mut indexed)?;
            rows.extend(indexed);
        }
        Ok(rows)
    }

    fn retain_positive_run_evidence(
        &self,
        plan: &Value,
        version: &MatterResultVersion,
        rows: &mut Vec<Value>,
    ) -> Result<()> {
        let origin = &plan["delegationOrigin"];
        let scope = json!({"workspaceId":origin["workspaceId"],"matterId":origin["matterId"],
            "task":{"sessionId":version.session_id,"planId":plan["planId"],"followUpEpoch":version.follow_up_epoch}});
        rows.retain_mut(|row| self.project_browser_row(row, &scope));
        let worker = origin["workerConversationId"].as_str();
        let verifier = origin["verifierConversationId"].as_str();
        let mut verifier_refs = HashSet::new();
        if plan["verificationReport"]["passed"] == true && origin["independentVerifier"] == "passed"
        {
            verifier_refs.extend(
                plan["verificationReport"]["evidenceRefs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
        }
        let mut host_refs = verifier_refs.clone();
        if let Some(reference) = plan["deliveryReview"]["diffEvidenceRef"].as_str() {
            host_refs.insert(reference);
        }
        for check in plan["criterionResults"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|check| check["passed"] == true)
        {
            host_refs.extend(
                check["evidenceRefs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
            host_refs.extend(check["evidenceRef"].as_str());
        }
        let mut positive = HashSet::new();
        if let Some(worker) = worker {
            let marker = format!(
                "worker-followup-{}-{}",
                version.session_id, version.follow_up_epoch
            );
            let store = ConversationStore::new(&self.home);
            let ((_, refs), _) = store
                .fold_committed(
                    worker,
                    || (version.follow_up_epoch == 0, HashSet::new()),
                    |(after_marker, refs), row, _| {
                        if row["kind"] == "user_followup" {
                            *after_marker = row["id"] == marker
                                && row["followUpEpoch"] == version.follow_up_epoch;
                        }
                        if !*after_marker || row["role"] != "assistant" {
                            return Ok(());
                        }
                        for candidate in rows.iter().filter(|candidate| {
                            candidate["conversationId"] == worker
                                && candidate["streamId"].is_string()
                                && candidate["streamId"] == row["streamId"]
                        }) {
                            if let Some(reference) = positive_result_ref(candidate, &row) {
                                refs.insert(reference.to_owned());
                            }
                        }
                        Ok(())
                    },
                )
                .map_err(|_| unknown_evidence())?;
            positive = refs;
        }
        rows.retain(|row| {
            let Some(reference) = row["evidenceRef"]
                .as_str()
                .filter(|reference| !reference.starts_with("tool-attempt://"))
            else {
                return false;
            };
            let conversation = row["conversationId"].as_str();
            let is_worker = worker.is_some() && conversation == worker;
            // The native verifier's direct tools have no planId. Their index
            // belongs to the pinned verifier conversation and the passing report.
            let is_verifier =
                verifier.is_some() && conversation == verifier && verifier_refs.contains(reference);
            let owned = row["planId"].is_string() && row["planId"] == plan["planId"]
                || row["planId"].is_null() && (is_worker || is_verifier);
            owned && (positive.contains(reference) || host_refs.contains(reference))
        });
        Ok(())
    }

    fn plan_tool_rows(&self, plan: &Value, refs: &[String]) -> Result<Vec<Value>> {
        let mut rows = ToolProvenance::new(&self.home)
            .list_for_plan_record(plan, None)
            .map_err(|_| unknown_evidence())?;
        rows.retain(|row| {
            row["evidenceRef"]
                .as_str()
                .is_some_and(|reference| refs.iter().any(|wanted| wanted == reference))
        });
        Ok(rows)
    }

    pub(super) fn direct_rows(&self, doc: &Value, refs: &[String]) -> Result<Vec<Value>> {
        let id = matter_id(doc)?;
        let store = ConversationStore::new(&self.home);
        let meta = store
            .read_metadata(id)
            .map_err(|_| unknown_evidence())?
            .metadata
            .ok_or_else(unknown_evidence)?;
        if meta["role"] != "matter_thread" || meta["workspaceId"] != doc["workspaceId"] {
            return Err(unknown_evidence());
        }
        let active = store
            .read_conversation_execution(id)
            .map_err(|_| unknown_evidence())?;
        let mut rows = ToolProvenance::new(&self.home)
            .list_for_conversation(id, None)
            .map_err(|_| unknown_evidence())?;
        rows.retain(|row| {
            row["evidenceRef"]
                .as_str()
                .is_some_and(|reference| refs.iter().any(|wanted| wanted == reference))
        });
        rows.retain_mut(|row| {
            let scope =
                json!({"workspaceId":doc["workspaceId"],"matterId":id,"turnId":row["streamId"]});
            self.project_browser_row(row, &scope)
        });
        if rows.len() != refs.len()
            || rows.iter().any(|row| {
                row["conversationId"] != id
                    || !row["planId"].is_null()
                    || !row["streamId"].is_string()
                    || !row["toolCallId"].is_string()
                    || !row["capabilityId"].as_str().is_some_and(|capability| {
                        crate::verifier::WORKER_CAPABILITY_CEILING.contains(&capability)
                            || capability.starts_with("local.mcp.")
                            || capability.starts_with("local.skill.")
                    })
            })
        {
            return Err(unknown_evidence());
        }
        let (found, _) = store
            .fold_committed(
                id,
                || (HashSet::new(), HashSet::new()),
                |(turns, found), message, _| {
                    if message["kind"] != "direct_tool_step" || message["role"] != "assistant" {
                        return Ok(());
                    }
                    let Some(turn) = message["turnId"].as_str() else {
                        return Ok(());
                    };
                    if message["directIntakeDigest"].is_string()
                        && message["matterBriefRevision"] == doc["briefRevision"]
                        && message["matterReopenedAt"] == doc["reopenedAt"]
                    {
                        turns.insert(turn.to_owned());
                    }
                    if !turns.contains(turn) || message["streamId"] != turn {
                        return Ok(());
                    }
                    for row in rows.iter().filter(|row| row["streamId"] == turn) {
                        let call = row["toolCallId"].as_str().unwrap_or_default();
                        if active.as_ref().is_some_and(|execution| {
                            execution.identity.stream_id == turn
                                && execution
                                    .pending_tools
                                    .iter()
                                    .any(|pending| pending.tool_call_id == call)
                        }) {
                            continue;
                        }
                        if let Some(reference) = positive_result_ref(row, &message) {
                            found.insert(reference.to_owned());
                        }
                    }
                    Ok(())
                },
            )
            .map_err(|_| unknown_evidence())?;
        if found.1.len() != refs.len() {
            return Err(unknown_evidence());
        }
        Ok(rows)
    }

    pub(super) fn complete_review(
        &self,
        supervisor: &SessionSupervisor,
        tx: &MatterRead<'_>,
        doc: &Value,
        live_plan: Option<&Value>,
    ) -> Result<(CandidateFacts, Vec<MatterCriterionReview>)> {
        let review = &doc["review"];
        let incomplete = || MatterError::Rejected("DELIVERY_CRITERION_UNVERIFIED");
        if !review["reviewId"].is_string()
            || review["briefRevision"] != doc["briefRevision"]
            || review["reopenedAt"] != doc["reopenedAt"]
        {
            return Err(incomplete());
        }
        let candidate = parse(review["candidate"].clone())?;
        if let Some(plan) = live_plan
            && !matches!(&candidate, MatterReviewCandidate::Run(MatterResultVersion { session_id, .. })
                if plan["delegationOrigin"]["sessionId"] == *session_id)
        {
            return Err(incomplete());
        }
        let facts = self.candidate_facts(supervisor, tx, doc, &candidate, live_plan)?;
        if facts.version != review["candidateVersion"] {
            return Err(stale());
        }
        let checks: Vec<MatterCriterionReview> = parse(review["criteria"].clone())?;
        let criteria = normalized_criteria(&parse(doc["doneMeans"].clone())?);
        for criterion in criteria.as_array().ok_or_else(invalid)? {
            let check = checks
                .iter()
                .find(|item| criterion["id"] == item.criterion_id)
                .filter(|item| item.status != MatterReviewStatus::Open)
                .ok_or_else(incomplete)?;
            facts.check_criterion(tx, doc, criterion, check)?;
        }
        Ok((facts, checks))
    }

    pub(super) fn project_effective_review(&self, tx: &MatterRead<'_>, doc: &mut Value) {
        if require_active(doc).is_err() || doc["review"]["reviewId"].is_null() {
            return;
        }
        let review = &doc["review"];
        let Ok(candidate) = parse(review["candidate"].clone()) else {
            return;
        };
        let Ok(steps) = parse::<Vec<MatterCriterionReview>>(review["criteria"].clone()) else {
            return;
        };
        let supervisor = SessionSupervisor::new(&self.home, None);
        let facts = self
            .candidate_facts(&supervisor, tx, doc, &candidate, None)
            .ok()
            .filter(|facts| facts.version == review["candidateVersion"]);
        let Ok(done) = parse::<DoneMeans>(doc["doneMeans"].clone()) else {
            return;
        };
        let mut items = normalized_criteria(&done);
        let mut remaining = 0;
        for item in items.as_array_mut().into_iter().flatten() {
            if let Some(step) = steps.iter().find(|step| item["id"] == step.criterion_id)
                && facts
                    .as_ref()
                    .is_some_and(|facts| facts.check_criterion(tx, doc, item, step).is_ok())
            {
                item["status"] = json!(step.status);
                if let Some(waiver) = &step.waiver_receipt_ref {
                    item["waiverReceiptRef"] = json!(waiver);
                }
            }
            if item["status"] == "open" {
                remaining += 1;
            }
        }
        doc["doneMeans"] = items;
        doc["review"]["remainingCriteria"] = json!(remaining);
        doc["review"]["candidateAvailable"] = json!(facts.is_some());
    }

    pub(crate) fn permits_acceptance(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        plan: &Value,
    ) -> bool {
        let origin = &plan["delegationOrigin"];
        let Some(id) = origin["matterId"].as_str() else {
            return true;
        };
        if origin["matterExecutionMode"] == "read_only_review"
            && plan["deliveryBinding"]["readOnlyReview"] == true
        {
            // A frozen review supports a different candidate and has its own Session gates.
            return true;
        }
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let doc = read.get(id)?;
            require_active(&doc)?;
            self.complete_review(supervisor, read, &doc, Some(plan))
                .map(|_| true)
        })
        .unwrap_or(false)
    }

    pub(super) fn review_delivery(
        &self,
        supervisor: &SessionSupervisor,
        tx: &MatterRead<'_>,
        doc: &mut Value,
        request: &DeliveryRequest,
    ) -> Result<Value> {
        self.review_delivery_with_plan(supervisor, tx, doc, request, None)
    }

    fn review_delivery_with_plan(
        &self,
        supervisor: &SessionSupervisor,
        tx: &MatterRead<'_>,
        doc: &mut Value,
        request: &DeliveryRequest,
        plan_override: Option<&Value>,
    ) -> Result<Value> {
        validate_text(&request.summary, MAX_TEXT)?;

        let review = doc["review"].clone();
        if request.review_id.as_deref() != review["reviewId"].as_str() {
            return Err(stale());
        }
        let (facts, checks) = self.complete_review(supervisor, tx, doc, plan_override)?;
        if request
            .session_id
            .as_ref()
            .is_some_and(|s| facts.run["sessionId"] != *s)
            || request
                .follow_up_epoch
                .is_some_and(|e| facts.run["followUpEpoch"] != e)
        {
            return Err(stale());
        }
        let plan = facts.plan.as_ref().unwrap_or(&Value::Null);
        if facts.plan.is_some() && !plan["resultAcceptance"]["acceptedAt"].is_string() {
            return Err(MatterError::Rejected("SESSION_ACCEPTANCE_REQUIRED"));
        }
        let mut items = normalized_criteria(&parse(doc["doneMeans"].clone())?);
        for item in items.as_array_mut().ok_or_else(invalid)? {
            let check = checks
                .iter()
                .find(|check| item["id"] == check.criterion_id)
                .ok_or_else(invalid)?;
            item["status"] = json!(check.status);
            if let Some(waiver) = &check.waiver_receipt_ref {
                item["waiverReceiptRef"] = json!(waiver);
            }
        }
        doc["doneMeans"] = items;
        let mut refs: Vec<_> = checks
            .iter()
            .flat_map(|check| check.evidence_refs.iter().cloned())
            .collect();
        refs.sort();
        refs.dedup();
        let artifacts: Vec<_> = facts
            .rows
            .iter()
            .filter(|row| {
                row["evidenceRef"]
                    .as_str()
                    .is_some_and(|r| refs.iter().any(|reference| reference == r))
            })
            .flat_map(|row| {
                row["artifactRefs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|reference| {
                        let reference = reference.as_str()?;
                        (crate::memory_secret_reason(reference).is_none()).then(|| {
                            json!({
                                "ref":reference,"evidenceRef":row["evidenceRef"],
                            })
                        })
                    })
            })
            .take(100)
            .collect();
        let mut snapshot = json!({
            "summary":request.summary, "deliveredAt":now(), "briefRevision":doc["briefRevision"],
            "sessionId":facts.run["sessionId"], "followUpEpoch":facts.run["followUpEpoch"],
            "targetVersion":facts.version["result"]["resultRevision"].as_str().map_or(doc["briefRevision"].clone(), |s| json!(s)),
            "commit":facts.version["git"]["commit"], "git":facts.run["git"],
            "evidenceRefs":refs, "artifacts":artifacts, "review":review,
            "acceptance":plan["resultAcceptance"], "trust":"verified",
        });
        let id = matter_id(doc)?;
        if let Some(diff) =
            crate::worktree::matter_worktree_diff(&plan["deliveryBinding"], &facts.version["git"])
            && let Ok(artifact) =
                peer_store::ToolArtifactStore::new(&self.home).publish_utf8(id, &diff, &|| false)
        {
            snapshot["diffArtifact"] = json!(artifact);
        }
        snapshot["fileSnapshots"] = json!(file_resources::capture(
            &self.home,
            id,
            &facts.run,
            &facts.rows,
            &snapshot["evidenceRefs"]
        ));
        let scope = doc["workspaceId"].as_str().ok_or_else(invalid)?;
        let mut deliverables = self.project_deliverables(
            scope,
            matter_id(doc)?,
            &snapshot,
            std::slice::from_ref(&facts.run),
        );
        deliverables.extend(self.pull_request_deliverables(doc, std::slice::from_ref(&facts.run)));
        snapshot["deliverables"] = json!(deliverables);
        Ok(snapshot)
    }
}

pub(super) fn positive_result_ref<'a>(indexed: &'a Value, message: &Value) -> Option<&'a str> {
    let call = indexed["toolCallId"].as_str()?;
    let reference = indexed["evidenceRef"].as_str()?;
    let result = &message["segments"]
        .as_array()?
        .iter()
        .find(|segment| segment["type"] == "tool-call" && segment["toolCallId"] == call)?["result"];
    let grant = message["permissionGrants"]
        .as_array()?
        .iter()
        .find(|grant| {
            grant["granted"] == true && grant["toolCallId"] == call && grant["grantId"].is_string()
        })?;
    if result["status"] != "success"
        || result["capabilityId"] != indexed["capabilityId"]
        || result["evidence"]["permissionGrantId"].is_string()
            && result["evidence"]["permissionGrantId"] != grant["grantId"]
        || result["output"]["ok"] == false
        || result["output"]["exitCode"]
            .as_i64()
            .is_some_and(|code| code != 0)
        || matches!(
            result["evidence"]["dispatchOutcome"].as_str(),
            Some("not_dispatched" | "unknown")
        )
    {
        return None;
    }
    peer_protocol::collect_tool_result_evidence_refs(Some(call), result)
        .ok()?
        .iter()
        .any(|value| value == reference)
        .then_some(reference)
}

pub(crate) fn result_evidence(plan: &Value) -> Vec<String> {
    fn visit(tasks: &Value, refs: &mut Vec<String>) {
        for task in tasks.as_array().into_iter().flatten() {
            refs.extend(read_refs(&task["evidenceRefs"]));
            visit(&task["subtasks"], refs);
        }
    }
    fn read_refs(value: &Value) -> impl Iterator<Item = String> + '_ {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
    }
    let mut refs: Vec<_> = read_refs(&plan["evidenceRefs"])
        .chain(read_refs(&plan["verificationReport"]["evidenceRefs"]))
        .collect();
    visit(&plan["tasks"], &mut refs);
    refs.sort();
    refs.dedup();
    refs
}

#[cfg(test)]
mod property_criteria;

#[cfg(test)]
#[test]
fn retains_only_report_bound_native_verifier_evidence() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let version = MatterResultVersion {
        session_id: "candidate".into(),
        follow_up_epoch: 0,
        result_revision: "revision".into(),
    };
    let plan = json!({
        "planId":"plan",
        "delegationOrigin":{"verifierConversationId":"verifier","independentVerifier":"passed"},
        "verificationReport":{"passed":true,"evidenceRefs":["tool-result://valid","tool-attempt://invalid"]},
    });
    let valid = json!({"conversationId":"verifier","evidenceRef":"tool-result://valid"});
    let mut rows = vec![
        valid.clone(),
        json!({"conversationId":"another","evidenceRef":"tool-result://valid"}),
        json!({"conversationId":"verifier","planId":"another","evidenceRef":"tool-result://valid"}),
        json!({"conversationId":"verifier","evidenceRef":"tool-result://outside-verdict"}),
        json!({"conversationId":"verifier","evidenceRef":"tool-attempt://invalid"}),
    ];
    service
        .retain_positive_run_evidence(&plan, &version, &mut rows)
        .unwrap();
    assert_eq!(rows, vec![valid]);
}

#[test]
fn failed_shell_output_never_verifies_a_candidate() {
    let indexed =
        json!({"toolCallId":"c","capabilityId":"local.shell.exec","evidenceRef":"tool-result://c"});
    let mut message = json!({
        "permissionGrants":[{"toolCallId":"c","granted":true,"grantId":"g"}],
        "segments":[{"type":"tool-call","toolCallId":"c","result":{
            "status":"success","capabilityId":"local.shell.exec","output":{"stdout":"passed"},
            "evidence":{"permissionGrantId":"g"}
        }}]
    });
    assert_eq!(
        positive_result_ref(&indexed, &message),
        Some("tool-result://c")
    );
    message["segments"][0]["result"]["status"] = json!("failed");
    assert_eq!(positive_result_ref(&indexed, &message), None);
}

#[test]
fn maintenance_clock_never_supplies_a_result_revision() {
    let mut plan = json!({"updatedAt":"2026-12-12T10:30:00Z"});
    assert!(result_revision(&plan).is_null());
    plan["workerResultRevision"] = json!("submitted");
    plan["updatedAt"] = json!("2026-12-12T11:00:00Z");
    assert_eq!(result_revision(&plan), "submitted");
    plan["resultAcceptance"] = json!({"resultRevision":"verified-report"});
    plan["updatedAt"] = json!("2026-12-12T11:30:00Z");
    assert_eq!(result_revision(&plan), "verified-report");
}
