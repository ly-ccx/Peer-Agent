use super::*;

impl MatterService {
    pub(in crate::matter) fn resolve_reviewed_candidate(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        id: &str,
        args: &Value,
    ) -> Result<Value> {
        if !holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        let operation = args["operationId"].as_str().ok_or_else(invalid)?;
        validate_key(operation)?;
        let summary = args["summary"].as_str().ok_or_else(invalid)?;
        validate_text(summary, MAX_TEXT)?;
        let expected = args["expectedRevision"].as_u64().ok_or_else(invalid)?;
        let op = Operation {
            scope,
            id: operation,
            actor: Actor::MainBot(id),
            memory_refs: &[],
        };
        let transition = supervisor.transition_lock_for_matter()?;
        let mut persisted_event = None;
        let mut accepted_candidate = None;
        let commit = self.mutate(&op, &json!(["resolve_reviewed_candidate", args]), |tx| {
            let mut doc = checked(
                tx,
                id,
                MatterVersions {
                    revision: expected,
                    brief_revision: None,
                },
            )?;
            require_active(&doc)?;
            let versions = current_versions(&doc);
            if !args["briefRevision"].is_null() && args["briefRevision"] != doc["briefRevision"] {
                return Err(MatterError::Rejected("BRIEF_REVISION_MISMATCH"));
            }
            if !self.closing_blockers(tx, &doc, false)?.is_empty() {
                return Err(MatterError::Rejected("SETTLEMENT_PENDING"));
            }
            let run = tx.runs(id, 0, 1, false)?.into_iter().next();
            let mut acceptance = None;
            let mut plan = None;
            if let Some(run) = run {
                let session_id = run["sessionId"].as_str().ok_or_else(stale_candidate)?;
                let epoch = run["followUpEpoch"].as_u64().unwrap_or_default();
                if let Some(requested) = args["runId"].as_str()
                    && tx
                        .session_owner(requested)?
                        .as_deref()
                        .is_some_and(|owner| owner != id)
                {
                    return Err(MatterError::Rejected("CROSS_MATTER_FORBIDDEN"));
                }
                for (field, expected) in [
                    ("runId", json!(session_id)),
                    ("followUpEpoch", json!(epoch)),
                    ("resultRevision", run["resultRevision"].clone()),
                ] {
                    if !args[field].is_null() && args[field] != expected {
                        return Err(MatterError::Rejected("STALE_CANDIDATE"));
                    }
                }
                let revision = run["resultRevision"].as_str().ok_or_else(|| {
                    if run["hostStatus"] == "verification_failed" {
                        MatterError::Rejected("VERIFICATION_FAILED")
                    } else {
                        stale_candidate()
                    }
                })?;
                let version = MatterResultVersion {
                    session_id: session_id.to_owned(),
                    follow_up_epoch: epoch,
                    result_revision: revision.to_owned(),
                };
                let candidate = MatterReviewCandidate::Run(version);
                let live = supervisor
                    .find_plan_by_session(scope, session_id)
                    .ok_or_else(stale_candidate)?;
                if live["delegationOrigin"]["matterId"] != id {
                    return Err(MatterError::Rejected("CROSS_MATTER_FORBIDDEN"));
                }
                if live["verificationReport"]["passed"] == false
                    || live["delegationOrigin"]["independentVerifier"] == "failed"
                {
                    return Err(MatterError::Rejected("VERIFICATION_FAILED"));
                }
                if !acceptance::independent_verifier_not_required(&live)
                    && live["verificationReport"]["passed"] != true
                {
                    return Err(MatterError::Rejected("VERIFICATION_REQUIRED"));
                }
                self.check_closure_artifacts(tx, id, session_id, &run, &live)?;
                let facts = self
                    .candidate_facts(supervisor, tx, &doc, &candidate, Some(&live))
                    .map_err(|error| match error {
                        MatterError::Rejected("DELIVERY_EVIDENCE_STALE") => stale_candidate(),
                        other => other,
                    })?;
                self.record_candidate_closure_review(
                    tx, &op, &mut doc, &facts, &candidate, args, summary,
                )?;
                let previous = live.clone();
                let mut live = live;
                if !live["resultAcceptance"]["acceptedAt"].is_string() {
                    live["resultAcceptance"] = json!({
                        "acceptedAt":now(),"acceptedBy":"main_bot","mode":"explicit",
                        "resultRevision":revision,
                    });
                }
                acceptance = Some((
                    session_id.to_owned(),
                    epoch,
                    live["resultAcceptance"].clone(),
                ));
                accepted_candidate = Some((previous, live["resultAcceptance"].clone()));
                plan = Some(live);
            }
            let request = DeliveryRequest {
                summary: summary.to_owned(),
                review_id: doc["review"]["reviewId"].as_str().map(str::to_owned),
                session_id: None,
                follow_up_epoch: None,
            };
            let mut delivery =
                self.review_delivery_with_plan(supervisor, tx, &mut doc, &request, plan.as_ref())?;
            if let Some(plan) = plan.as_ref() {
                delivery["targetConversationId"] =
                    plan["delegationOrigin"]["parentConversationId"].clone();
                delivery["replyTo"] = plan["delegationOrigin"]["anchorMessageIds"].clone();
            }
            doc["status"] = json!("delivered");
            doc["waiting"] = Value::Null;
            doc["needsYou"] = json!(false);
            doc["candidateReview"]["phase"] =
                json!(peer_protocol::project_matter::MatterReviewPhase::Delivered);
            let activity = Self::record_delivery(&op, tx, &mut doc, summary, delivery)?;
            let event = tx.append_matter_event(
                id,
                super::primitives::CollaborationEvent {
                    kind: "resolution",
                    role: "parent_bot",
                    author: "parent",
                    run_id: acceptance.as_ref().map(|(session, _, _)| session.clone()),
                    reply_to: None,
                    blocking: false,
                    body: summary,
                    payload: json!({"outcome":"done"}),
                    artifact_path: None,
                    artifact_sha: None,
                    event_id: &activity.activity_id,
                }
                .into(),
            )?;
            doc["latestSeq"] = json!(event.seq);
            if let Some((session, epoch, acceptance)) = acceptance {
                let mut run = tx.run(id, &session, epoch)?;
                run["acceptance"] = acceptance;
                run["hostStatus"] = json!("accepted");
                tx.link_run(id, &session, epoch, &run)?;
            }
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            let mut response = receipt(&doc, &activity);
            response["eventId"] = json!(event.event_id);
            persisted_event = Some(event);
            response["lifecycleState"] = json!("done");
            response["status"] = json!("delivered");
            response["revision"] = doc["revision"].clone();
            Ok(response)
        })?;
        drop(transition);
        if let Some(event) = persisted_event {
            self.mirror_event(id, &event);
        }
        if let Some((candidate, acceptance)) = accepted_candidate {
            let _ = supervisor.apply_matter_acceptance(&candidate, &acceptance);
        }
        Ok(commit.receipt)
    }

    fn check_closure_artifacts(
        &self,
        tx: &MatterRead<'_>,
        id: &str,
        session: &str,
        run: &Value,
        plan: &Value,
    ) -> Result<()> {
        let drifted = || MatterError::Rejected("CANDIDATE_HEAD_DRIFTED");
        let git = execution::candidate_git_version(plan).map_err(|_| drifted())?;
        let binding = &plan["deliveryBinding"];
        // An authorized in-place Git Run still has a frozen repository and base.
        // Only a plain-directory binding has no Git snapshot to verify.
        let requires_diff = run["executionMode"] == "write"
            && (binding["executionIsolation"] != "none"
                || binding["repoKey"].is_string()
                || binding["repoRoot"].is_string()
                || binding["repoCommonDir"].is_string()
                || binding["baselineCommit"].is_string());
        let artifacts = tx.latest_matter_artifacts(id)?;
        for (kind, error) in [("report", "MISSING_REPORT"), ("diff", "MISSING_DIFF")] {
            if kind == "diff" && !requires_diff {
                continue;
            }
            let artifact = artifacts
                .iter()
                .find(|artifact| artifact.kind == kind && artifact.run_id == session)
                .ok_or(MatterError::Rejected(error))?;
            let file = peer_store::MatterFiles::new(&self.home)
                .read_artifact_slice(id, &artifact.relative_path, 0, artifact.bytes as u64)
                .map_err(|_| MatterError::Rejected(error))?;
            if file.bytes.is_empty()
                || file.total_bytes != artifact.bytes as u64
                || crate::sha256_hex(&file.bytes) != artifact.sha256
            {
                return Err(MatterError::Rejected(error));
            }
            if kind == "diff" {
                let diff: Value = serde_json::from_slice(&file.bytes)
                    .map_err(|_| MatterError::Rejected(error))?;
                if diff["diffStatus"] != "ready" || !diff["headSha"].is_string() {
                    return Err(MatterError::Rejected(error));
                }
                let head = if git.is_null() {
                    crate::worktree::in_place_delivery_head(binding).ok_or_else(drifted)?
                } else {
                    git["commit"].as_str().ok_or_else(drifted)?.to_owned()
                };
                let base = binding["baselineCommit"].as_str().ok_or_else(drifted)?;
                if diff["headSha"] != head || diff["baseSha"] != base {
                    return Err(drifted());
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_candidate_closure_review(
        &self,
        tx: &MatterWrite<'_>,
        op: &Operation<'_>,
        doc: &mut Value,
        facts: &CandidateFacts,
        candidate: &MatterReviewCandidate,
        args: &Value,
        summary: &str,
    ) -> Result<()> {
        if args["verifiedCriteria"].is_null()
            && args["evidenceRefs"].is_null()
            && doc["review"]["candidateVersion"] == facts.version
            && doc["review"]["briefRevision"] == doc["briefRevision"]
            && doc["review"]["reopenedAt"] == doc["reopenedAt"]
        {
            return Ok(());
        }
        let criteria = normalized_criteria(&parse(doc["doneMeans"].clone())?);
        let criteria = criteria.as_array().ok_or_else(invalid)?;
        let mut checks: Vec<MatterCriterionReview> = if args["verifiedCriteria"].is_null() {
            let plan = facts.plan.as_ref().ok_or_else(stale_candidate)?;
            if criteria.len() != 1 && plan["verificationReport"]["passed"] != true {
                return Err(MatterError::Rejected("DELIVERY_CRITERION_UNVERIFIED"));
            }
            let refs = if args["evidenceRefs"].is_null() {
                let allowed = facts.refs();
                let mut refs = result_evidence(plan)
                    .into_iter()
                    .filter(|reference| allowed.contains(reference.as_str()))
                    .collect::<Vec<_>>();
                refs.sort();
                refs.truncate(100);
                refs
            } else {
                parse(args["evidenceRefs"].clone())?
            };
            criteria
                .iter()
                .map(|criterion| {
                    Ok(MatterCriterionReview {
                        criterion_id: criterion["id"].as_str().ok_or_else(invalid)?.to_owned(),
                        status: MatterReviewStatus::Met,
                        evidence_refs: refs.clone(),
                        summary: summary.to_owned(),
                        waiver_receipt_ref: None,
                    })
                })
                .collect::<Result<_>>()?
        } else {
            parse(args["verifiedCriteria"].clone())?
        };
        if checks.len() != criteria.len() {
            return Err(MatterError::Rejected("DELIVERY_CRITERION_UNVERIFIED"));
        }
        let mut seen = HashSet::new();
        for check in &mut checks {
            let criterion = criteria
                .iter()
                .find(|item| item["id"] == check.criterion_id)
                .ok_or_else(invalid)?;
            if !seen.insert(check.criterion_id.clone()) || check.status == MatterReviewStatus::Open
            {
                return Err(MatterError::Rejected("DELIVERY_CRITERION_UNVERIFIED"));
            }
            facts.check_criterion(tx, doc, criterion, check)?;
        }
        let review = json!({
            "reviewId":uuid::Uuid::new_v4().to_string(),"candidate":candidate,
            "candidateVersion":facts.version,"criteria":checks,"briefRevision":doc["briefRevision"],
            "reopenedAt":doc["reopenedAt"],"reviewedAt":now(),"reviewedBy":op.actor.name(),
        });
        doc["review"] = review.clone();
        op.record(tx, doc, "matter_reviewed", "", review)?;
        Ok(())
    }
}

fn stale_candidate() -> MatterError {
    MatterError::Rejected("STALE_CANDIDATE")
}
