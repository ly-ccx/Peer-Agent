use super::*;
use peer_store::matter::v10 as db;

fn stale() -> ProjectError {
    ProjectError::code("session_state_changed")
}
fn unknown() -> ProjectError {
    ProjectError::code("OUTCOME_UNKNOWN")
}
fn error(e: db::Error) -> ProjectError {
    match e {
        db::Error::Unknown => unknown(),
        db::Error::OperationConflict => ProjectError::code("operation_conflict"),
        _ => stale(),
    }
}

impl SessionSupervisor {
    #[allow(clippy::too_many_arguments)]
    pub async fn verify_requested_session(
        &self,
        plan: Value,
        focus: Option<&str>,
        model: Option<&NativeModel>,
        cancel: &CancellationToken,
        owns: impl Fn() -> bool,
        operation: Option<&str>,
        version: Option<i64>,
    ) -> Result<Value, ProjectError> {
        let o = &plan["delegationOrigin"];
        if o["matterId"].is_null() {
            return self
                .reverify_session(plan, focus, model, cancel, owns)
                .await;
        }
        let (Some(key), Some(expected)) = (
            operation.filter(|s| !s.trim().is_empty() && s.len() <= 128),
            version.filter(|v| *v > 0),
        ) else {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        };
        let w = o["workspaceId"].as_str().ok_or_else(stale)?;
        let session = o["sessionId"].as_str().ok_or_else(stale)?;
        let plan_id = plan["planId"].as_str().ok_or_else(stale)?;
        let matter = o["matterId"].as_str().ok_or_else(stale)?;
        let epoch = o["followUpEpoch"].as_i64().ok_or_else(stale)?;
        let attempt = o["attemptNo"].as_i64().ok_or_else(stale)?;
        let (bot, l) = self.registered_bot_parent(w)?.ok_or_else(stale)?;
        if !owns()
            || cancel.is_cancelled()
            || o["parentConversationId"] != l
            || plan["status"] != "completed"
            || plan["resultAcceptance"]["acceptedAt"].is_string()
            || o["supersededBy"].is_string()
            || self.read_plan(plan_id)? != plan
        {
            return Err(stale());
        }
        let policy = crate::verifier::review_access(&self.data_home, w, &plan)?;
        let access = policy.snapshot()?;
        let mut candidate = plan.clone();
        self.evaluate_deterministic_criteria(&mut candidate);
        if !self.admit_review(&mut candidate)
            || plan["verificationV2"]["revision"] != candidate["verificationV2"]["revision"]
        {
            return Err(ProjectError::code("candidate_changed"));
        }
        let revision = plan["verificationV2"]["revision"]
            .as_str()
            .ok_or_else(stale)?;
        let mut refs = self.indexed_evidence_refs_for_plan(&candidate);
        let evidence = refs.clone();
        let run = Self::record_verifier_run(&mut candidate);
        let guard = self.register_verification(w, session, plan_id, run.clone(), cancel, &owns)?;
        let mut k = db::MatterKernelV10::open_live(&self.data_home).map_err(error)?;
        let owner = peer_store::HostLeaseStore::new(&self.data_home)
            .inspect(w)?
            .filter(|s| s.pid == std::process::id())
            .ok_or_else(stale)?;
        let generation = k
            .workspace_writer_state(w)
            .map_err(error)?
            .ok_or_else(stale)?
            .generation;
        let fence = || db::Fence {
            workspace: w,
            owner: &owner.host_id,
            generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        let f = fence();
        let claim = k
            .begin_review(
                db::Operation { fence: f, key },
                db::ReviewRequest {
                    bot: &bot,
                    matter,
                    session,
                    epoch,
                    attempt,
                    expected,
                    revision,
                    verifier: &run,
                    request_digest: &crate::sha256_json(&json!([
                        w, bot, session, epoch, attempt, plan_id, revision, focus
                    ])),
                },
                f.now + 330_000,
            )
            .map_err(error)?;
        if let db::ReviewClaim::Replay(receipt) = claim {
            return review_receipt(receipt);
        }
        candidate["reviewLease"] = json!(run);
        candidate["delegationOrigin"]["phase"] = json!("verifying");
        self.verify_plan(&mut candidate, &mut refs, &run, focus, model, guard.token())
            .await;
        if !owns()
            || guard.token().is_cancelled()
            || candidate["reviewUnknown"] == true
            || policy.snapshot().ok() != Some(access)
            || self.read_plan(plan_id).ok().as_ref() != Some(&plan)
            || self.indexed_evidence_refs_for_plan(&plan) != evidence
            || self.inspect_candidate(&plan).is_none_or(|g| {
                g.revision != revision
                    || g.deterministic_gate
                        != peer_protocol::verification::DeterministicGate::Passed
            })
        {
            let _ = k.abandon_review(fence(), &run);
            return Err(unknown());
        }
        let mut review = candidate["verificationV2"].clone();
        review["verifierReceipt"] = candidate["runner"]["verifierRuns"]
            .as_array()
            .and_then(|r| r.last())
            .cloned()
            .ok_or_else(unknown)?;
        let status = review["semantic_verification"]["state"]
            .as_str()
            .ok_or_else(unknown)?;
        let receipt = k
            .finish_review(
                db::Operation {
                    fence: fence(),
                    key,
                },
                &run,
                status,
                &review,
            )
            .map_err(error)?;
        review_receipt(receipt)
    }
}
fn review_receipt(receipt: Value) -> Result<Value, ProjectError> {
    if receipt["timedOut"] == true {
        return Err(ProjectError::code("verifier_timeout"));
    }
    Ok(receipt)
}
