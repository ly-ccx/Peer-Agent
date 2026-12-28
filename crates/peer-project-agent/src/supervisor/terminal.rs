//! Bound worker exits enter the local receipt ledger directly. The compatibility
//! session file remains readable but is never scanned to infer a result.
use super::*;
use peer_protocol::verification::{DeterministicGate, SemanticVerification, VerificationV2};
use peer_store::matter::{MatterStore, v10 as db};

fn unconfirmed() -> ProjectError {
    ProjectError::code("OUTCOME_UNKNOWN")
}
fn required(value: &Value) -> Result<&str, ProjectError> {
    value
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(unconfirmed)
}

impl SessionSupervisor {
    pub(crate) fn bound_worker_preflight(
        &self,
        plan: &Value,
    ) -> Result<Option<db::WorkerLaunch>, ProjectError> {
        use peer_protocol::project_matter::WorkerCheckoutFailure;
        let o = &plan["delegationOrigin"];
        let Some(matter) = o["matterId"].as_str() else {
            return Ok(None);
        };
        let workspace = required(&o["workspaceId"])?;
        let session = required(&o["sessionId"])?;
        let plan_id = required(&plan["planId"])?;
        let epoch = o["followUpEpoch"].as_u64().ok_or_else(unconfirmed)?;
        let attempt = o["attemptNo"].as_u64().ok_or_else(unconfirmed)?;
        let bot = self
            .profiles
            .read_strict(workspace)?
            .filter(|p| p.is_active() && p.workspace_id == workspace)
            .and_then(|p| p.registration_id)
            .ok_or(WorkerCheckoutFailure::MatterBindingMismatch)?;
        let proof = MatterStore::new(&self.data_home)
            .require(
                workspace,
                peer_store::matter::MatterQuery::preflight_worker(
                    &bot, matter, plan_id, session, epoch, attempt,
                ),
            )
            .map_err(|_| WorkerCheckoutFailure::LeaseChanged)?;
        if o["parentConversationId"] != proof.logical {
            return Err(WorkerCheckoutFailure::ParentConversationOwnerMismatch.into());
        }
        if plan["checkpointRun"] != proof.run {
            return Err(WorkerCheckoutFailure::LeaseChanged.into());
        }
        Ok(Some(proof))
    }
    pub(super) fn start_bound_worker_lease(
        &self,
        plan: &Value,
        cancel: &CancellationToken,
    ) -> Result<Option<super::worker_lease::WorkerRunLease>, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let Some(matter) = origin["matterId"].as_str() else {
            return Ok(None);
        };
        let workspace = required(&origin["workspaceId"])?;
        let proof = self.bound_worker_preflight(plan)?.ok_or_else(unconfirmed)?;
        let lease = MatterStore::new(&self.data_home)
            .claim_preflight_worker(&proof, chrono::Utc::now().timestamp_millis())
            .map_err(|_| unconfirmed())?;
        Ok(Some(super::worker_lease::WorkerRunLease::new(
            &self.data_home,
            workspace,
            matter,
            &lease.run_id,
            lease.fencing_token,
            cancel,
        )))
    }

    pub(crate) fn cancel_bound_reservation(
        &self,
        w: &str,
        expected: &Value,
        operation: &str,
        reason: &str,
    ) -> Result<Value, ProjectError> {
        let _guard = self.transition_lock()?;
        let mut plan = self.read_plan(required(&expected["planId"])?)?;
        Self::check_episode_generation(expected, &plan)?;
        let o = &plan["delegationOrigin"];
        let bot = self
            .profiles
            .read_strict(w)?
            .filter(|p| p.is_active())
            .and_then(|p| p.registration_id)
            .ok_or_else(unconfirmed)?;
        let matter = required(&o["matterId"])?;
        let session = required(&o["sessionId"])?;
        let plan_id = required(&plan["planId"])?;
        let epoch = o["followUpEpoch"].as_u64().ok_or_else(unconfirmed)?;
        let attempt = o["attemptNo"].as_u64().ok_or_else(unconfirmed)?;
        let proof = MatterStore::new(&self.data_home)
            .require(
                w,
                peer_store::matter::MatterQuery::preflight_worker(
                    &bot, matter, plan_id, session, epoch, attempt,
                ),
            )
            .map_err(|_| unconfirmed())?;
        if !proof.is_reserved()
            || plan["checkpointRun"] != proof.run
            || self.has_live_episode(&plan)
            || !o["runtimeAdmission"].is_null()
        {
            return Err(unconfirmed());
        }
        plan["delegationOrigin"]["cancellation"] =
            json!({"phase":"completed","operationId":operation,"reason":reason});
        plan["status"] = json!("cancelled");
        self.persist_matter_terminal(&mut plan, None)?;
        Ok(
            json!({"disposition":"cancelled","fenced":false,"runId":proof.run,"sessionId":proof.session,"followUpEpoch":epoch}),
        )
    }
    #[inline(never)]
    pub(crate) fn persist_matter_terminal(
        &self,
        plan: &mut Value,
        token: Option<i64>,
    ) -> Result<(), ProjectError> {
        self.persist_episode_terminal(plan, token, None).map(|_| ())
    }

    pub(super) fn persist_episode_terminal(
        &self,
        plan: &mut Value,
        token: Option<i64>,
        episode: Option<&super::worker_fence::Episode>,
    ) -> Result<Option<db::NextTurn>, ProjectError> {
        use db::TerminationKind::*;
        let origin = &plan["delegationOrigin"];
        let workspace = required(&origin["workspaceId"])?;
        let session = required(&origin["sessionId"])?;
        let epoch = origin["followUpEpoch"].as_i64().unwrap_or(0);
        let attempt = origin["attemptNo"].as_i64().unwrap_or(1);
        let matter = required(&origin["matterId"])?;
        let bot = self
            .profiles
            .read_strict(workspace)?
            .filter(|p| p.is_active() && p.workspace_id == workspace)
            .and_then(|p| p.registration_id)
            .ok_or_else(unconfirmed)?;
        let mut k = db::MatterKernelV10::open_live(&self.data_home).map_err(|_| unconfirmed())?;
        let authority = k
            .resolve_run_authority(workspace, session, epoch, attempt)
            .map_err(|_| unconfirmed())?
            .ok_or_else(unconfirmed)?;
        let row = &authority.run;
        if row.matter_id != matter
            || authority.matter.owner_bot_id != bot
            || row.brief_revision != origin["matterBriefRevision"]
            || !authority.current_slot
            || row.brief_revision != authority.matter.brief_revision
        {
            return Err(ProjectError::code("session_state_changed"));
        }
        let host = peer_store::HostLeaseStore::new(&self.data_home)
            .inspect(workspace)
            .map_err(|_| unconfirmed())?
            .filter(|l| l.pid == std::process::id())
            .ok_or_else(unconfirmed)?;
        let writer = k
            .workspace_writer_state(workspace)
            .map_err(|_| unconfirmed())?
            .ok_or_else(unconfirmed)?;
        let fence = db::Fence {
            workspace,
            owner: &host.host_id,
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        let run = db::Run {
            matter,
            run: &row.run_id,
            epoch,
            version: row.version,
        };
        let outcome = required(&plan["status"])?;
        let key = format!("worker-exit:{}:{epoch}:{attempt}", row.run_id);
        let op = db::Operation { fence, key: &key };
        let uncertain = origin["runtimeOutcome"] == "unknown";
        let cancellation = &origin["cancellation"];
        use peer_protocol::project_matter::WorkerCheckoutFailure;
        let checkout_failure = if plan["failure"]["code"] == WorkerCheckoutFailure::CODE
            && plan["failure"]["diagnostic"]["failureStage"] == "preflight"
        {
            serde_json::from_value::<WorkerCheckoutFailure>(
                plan["failure"]["diagnostic"]["failureReasonCode"].clone(),
            )
            .ok()
        } else {
            None
        };
        let kind = match (row.state.as_str(), outcome, token) {
            ("waiting", "cancelled", None)
                if cancellation["phase"] == "completed"
                    && cancellation["operationId"].is_string() =>
            {
                let waiting: Value = serde_json::from_str(
                    authority
                        .matter
                        .waiting_json
                        .as_deref()
                        .ok_or_else(unconfirmed)?,
                )
                .map_err(|_| unconfirmed())?;
                if waiting["run"] != row.run_id {
                    return Err(unconfirmed());
                }
                Some(ParkedCancelled {
                    released_token: waiting["releasedToken"].as_i64().ok_or_else(unconfirmed)?,
                    question_seq: waiting["seq"]
                        .as_str()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(unconfirmed)?,
                    checkpoint_version: plan["checkpointVersion"]
                        .as_i64()
                        .ok_or_else(unconfirmed)?,
                })
            }
            ("reserved", "cancelled", None)
                if cancellation["phase"] == "completed"
                    && cancellation["operationId"].is_string() =>
            {
                Some(if cancellation["reason"] == "plan_approval_denied" {
                    ApprovalDenied
                } else {
                    QueueCancelled
                })
            }
            ("reserved", "failed", None)
                if checkout_failure
                    .is_some_and(|reason| reason != WorkerCheckoutFailure::LeaseChanged)
                    || plan["failure"]["launchRejected"] == true
                    || plan["failure"]["failureV1"].is_object()
                    || plan["failure"]["runtimeAdmission"].is_object() =>
            {
                Some(LaunchFailed)
            }
            ("running" | "waiting" | "stopping", "failed", Some(lease_token))
                if plan["failure"]["code"].is_string() =>
            {
                Some(WorkerFailed { lease_token })
            }
            ("running" | "waiting" | "stopping", "cancelled", Some(lease_token)) => {
                Some(WorkerCancelled { lease_token })
            }
            ("running" | "waiting" | "stopping", "interrupted", Some(lease_token)) => {
                Some(WorkerInterrupted { lease_token })
            }
            _ => None,
        };
        let report = if !uncertain
            && token.is_some()
            && origin["reportVersion"].is_i64()
            && origin["reportRegisterError"].is_null()
        {
            MatterStore::new(&self.data_home)
                .latest_matter_artifacts(workspace, matter)
                .map_err(|_| unconfirmed())?
                .into_iter()
                .find(|a| {
                    a.kind == "report"
                        && a.run_id == session
                        && a.version == origin["reportVersion"]
                        && a.relative_path == origin["reportPath"]
                        && a.bytes > 0
                })
        } else {
            None
        };
        let failure_reason_code = plan["failure"]["diagnostic"]["failureReasonCode"]
            .as_str()
            .or_else(|| plan["failure"]["diagnostic"]["deliveryReasonCode"].as_str())
            .or_else(|| plan["failure"]["code"].as_str())
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 96
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            });
        // An observed clean exit with missing/invalid delivery is a failed
        // contract. Never infer an unobserved write from an artifact error.
        let delivery_missing = outcome == "completed" && report.is_none() && !uncertain;
        let (kind, failure_reason_code) = if delivery_missing {
            (
                token.map(|lease_token| WorkerFailed { lease_token }),
                Some("delivery_unavailable"),
            )
        } else {
            (kind, failure_reason_code)
        };
        self.release_path_lease(session);
        if let (Some(report), Some(lease_token)) = (report, token) {
            let inspection = self.inspect_candidate_details(plan);
            let mut refs = self.indexed_evidence_refs_for_plan(plan);
            refs.insert(format!("artifact:sha256:{}", report.sha256));
            let mut review = plan["verificationV2"].clone();
            if outcome == "completed"
                && review.is_null()
                && let Some(details) = inspection.as_deref()
            {
                let mut synthesized = details.verification.clone();
                if synthesized.deterministic_gate == DeterministicGate::Passed {
                    synthesized.semantic_verification = Some(SemanticVerification::Skipped {
                        reason: "not_required".into(),
                    });
                }
                review = json!(synthesized);
            }
            let status = if outcome != "completed" {
                "skipped"
            } else if let Ok(check) = serde_json::from_value::<VerificationV2>(review.clone()) {
                if check.deterministic_gate != DeterministicGate::Passed {
                    "blocked"
                } else {
                    match check.semantic_verification {
                        Some(SemanticVerification::Passed) => "passed",
                        Some(SemanticVerification::Rejected { .. }) => "rejected",
                        Some(SemanticVerification::Skipped { .. }) => "passed",
                        None if crate::acceptance::independent_verifier_not_required(plan) => {
                            "passed"
                        }
                        _ => "infra_unavailable",
                    }
                }
            } else if crate::acceptance::independent_verifier_not_required(plan) {
                "passed"
            } else {
                "infra_unavailable"
            };
            let mut verified = if review.is_object() {
                review.clone()
            } else {
                json!({})
            };
            if let Some(receipt) = plan["runner"]["verifierRuns"]
                .as_array()
                .and_then(|r| r.last())
            {
                verified["verifierReceipt"] = receipt.clone();
            }
            if plan["deliveryReview"].is_object() {
                verified["deliveryReview"] = plan["deliveryReview"].clone();
            }
            if plan["criterionResults"].is_array() {
                verified["criterionResults"] = plan["criterionResults"].clone();
            }
            if let Some(details) = inspection.as_deref() {
                verified["evidenceFacts"] = json!(details.evidence_facts);
                if let Some(wf) = &details.worktree_facts {
                    verified["worktreeFacts"] = json!(wf);
                }
                verified["attentionFlags"] = json!(details.attention_flags);
            }
            if outcome != "completed"
                && let Some(code) = failure_reason_code
            {
                verified["failureReasonCode"] = json!(code);
            }
            let evidence = db::Evidence {
                report_digest: &report.sha256,
                commit: plan["matterResultGit"]["commit"].as_str(),
                evidence_refs: refs.into_iter().collect(),
                outcome,
                lease_token,
            };
            if let Some(episode) = episode
                && outcome == "completed"
                && origin["readOnly"] == true
            {
                let cid = required(&origin["workerConversationId"])?;
                let observe = || {
                    super::checkpoint::worker_store(&self.data_home)
                        .require(
                            workspace,
                            peer_store::matter::MatterQuery::peer_worker_followup(
                                matter,
                                session,
                                0,
                                cid.to_owned(),
                                origin["runtimeAdmission"].clone(),
                            ),
                        )
                        .map_err(|_| unconfirmed())
                };
                let original = observe()?;
                if !original.matches_episode(&episode.key) {
                    return Err(unconfirmed());
                }
                if original.has_queue() {
                    let exit = format!("{key}:{}", episode.key.generation);
                    let finish = |original, evidence| {
                        db::actor_for(&self.data_home)
                            .map_err(|_| unconfirmed())?
                            .finish_peer_turn(
                                db::Operation { fence, key: &exit },
                                run,
                                evidence,
                                (status, &verified),
                                original,
                                (
                                    origin["workerTurnsUsed"].as_u64().ok_or_else(unconfirmed)?,
                                    origin["workerTurnLimit"].as_u64().ok_or_else(unconfirmed)?,
                                ),
                                || episode.try_hold_policy(&self.data_home, workspace, true),
                            )
                            .map_err(|_| unconfirmed())
                    };
                    #[cfg(test)]
                    if super::peer_opening::CUT.get() == super::peer_opening::Cut::RepeatStart
                        && !original.is_claimed_turn()
                    {
                        return super::peer_opening::race_settlement(
                            finish,
                            original,
                            observe()?,
                            evidence,
                        );
                    }
                    return finish(original, evidence);
                }
            }
            k.settle_reviewed(op, run, evidence, Some((status, &verified)))
                .map_err(|_| unconfirmed())?;
        } else if let Some(kind) = kind.filter(|_| !uncertain) {
            let digest = sha256_json(&json!([
                workspace,
                matter,
                session,
                epoch,
                attempt,
                origin["executionGeneration"],
                outcome,
                cancellation,
                plan["failure"]["code"],
                plan["failure"]["failureV1"],
                checkout_failure,
                token
            ]));
            let proof = db::HostTermination {
                session,
                attempt,
                kind,
                failure_code: failure_reason_code,
                checkout_failure,
                receipt_digest: &digest,
            };
            let receipt = format!("proof:{key}");
            // Only a live isolated episode can offer its original binding.
            // A receipt replay, recovery scan or cancellation cannot supply one.
            let original = episode.map(|e| &e.key).and_then(|episode| {
                let query = peer_store::matter::MatterQuery::peer_worker_followup(
                    matter,
                    session,
                    episode.follow_up_epoch,
                    origin["workerConversationId"].as_str()?.to_owned(),
                    origin["runtimeAdmission"].clone(),
                );
                super::checkpoint::worker_store(&self.data_home)
                    .require(workspace, query)
                    .ok()
                    .filter(|observed| observed.matches_episode(episode))
            });
            if let Some(original) = original {
                db::actor_for(&self.data_home)
                    .map_err(|_| unconfirmed())?
                    .settle_peer_failure(op, run, &receipt, proof, original)
                    .map_err(|_| unconfirmed())?;
            } else {
                k.record_termination(
                    db::Operation {
                        fence,
                        key: &receipt,
                    },
                    run,
                    proof,
                )
                .map_err(|_| unconfirmed())?;
                k.terminate_without_report(op, run, &receipt, proof)
                    .map_err(|_| unconfirmed())?;
            }
        } else {
            k.retain_unknown_execution(
                db::Operation {
                    fence,
                    key: &format!("unknown:{key}"),
                },
                run,
            )
            .map_err(|_| unconfirmed())?;
            plan["delegationOrigin"]["runtimeOutcome"] =
                json!(if row.execution_mode == "read_only" {
                    "interrupted"
                } else {
                    "unknown"
                });
            return Ok(None);
        }
        if origin["runtimeOutcome"] != "unknown" && external_worker::external(plan) {
            crate::matter::MatterService::new(&self.data_home)
                .close_external_session_meta(matter, session, epoch as u64)
                .map_err(|_| unconfirmed())?;
        }
        // The kernel already committed the outcome and may have retired the
        // slot. Its checkpoint is frozen, even when the host restarts here.
        Ok(None)
    }
}

#[test]
fn host_failure_without_report_records_real_exit_or_read_only_interruption() {
    for confirmed in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(project.path(), Some("Bot")).unwrap();
        let w = &entry.workspace_id;
        host.ensure_lease(w).unwrap();
        let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
        let l = k
            .register_bot(w, &profile.registration_id.unwrap())
            .unwrap();
        let generation = k.workspace_writer_state(w).unwrap().unwrap().generation;
        let fence = db::Fence {
            workspace: w,
            owner: host.host_id(),
            generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        k.initialize_run(db::Operation{fence,key:"create"},&l,db::Run{matter:"m",run:"r",version:1,epoch:0},"s",&json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}),60000).unwrap();
        let mut plan = json!({"planId":"task","status":"failed","failure":{"code":"WORKER_FAILED"},"delegationOrigin":{"workspaceId":w,"sessionId":"s","matterId":"m","matterBriefRevision":1,"followUpEpoch":0,"executionGeneration":"gen"}});
        host.supervisor()
            .persist_matter_terminal(&mut plan, confirmed.then_some(1))
            .unwrap();
        let context = k
            .read_task_turn_context(w, "m", "r", 0, Some(1), 1)
            .unwrap();
        assert_eq!(context.authority.run.state, "settled");
        let result = context.result.unwrap();
        assert_eq!(
            result.execution_outcome,
            if confirmed { "failed" } else { "interrupted" }
        );
        assert_eq!(result.verification_status, "skipped");
        assert_eq!(context.target.unwrap().kind, "settled");
        assert!(plan["delegationOrigin"]["terminalEvent"].is_null());
    }
}
