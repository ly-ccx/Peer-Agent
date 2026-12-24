use super::*;

impl SessionSupervisor {
    pub(super) fn complete_worker_plan(plan: &mut Value, refs: HashSet<String>) {
        if plan["delegationOrigin"]["matterId"].is_string() {
            plan["workerResultRevision"] = json!(uuid::Uuid::new_v4().to_string());
            plan["workerResultAt"] = json!(now_iso());
        }
        plan["status"] = json!("completed");
        plan["updatedAt"] = json!(now_iso());
        plan["delegationOrigin"]["phase"] = json!("completed");
        let mut refs: Vec<_> = refs.into_iter().collect();
        refs.sort();
        if !refs.is_empty() {
            plan["evidenceRefs"] = json!(refs);
        }
        if let Some(tasks) = plan["tasks"].as_array_mut() {
            for task in tasks.iter_mut() {
                task["status"] = json!("completed");
                if !refs.is_empty() {
                    task["evidenceRefs"] = json!(refs);
                }
            }
            let total = tasks.len();
            plan["progress"] = json!({
                "total": total,
                "completed": total,
                "failed": 0,
                "blocked": 0,
                "percent": if total > 0 { 100 } else { 0 },
            });
        }
    }

    /// Host-owned deterministic criterion evaluator (never trusts worker prose):
    /// Checks confined `file-exists` and `file-contains` criteria on disk and registers
    /// the host verification observation in the Plan.
    pub(super) fn evaluate_deterministic_criteria(&self, plan: &mut Value) {
        let Some(plan_id) = plan["planId"].as_str().map(str::to_owned) else {
            return;
        };
        let Some(conv_id) = plan["conversationId"].as_str().map(str::to_owned) else {
            return;
        };
        let Some(ws_root) = plan["targetWorkspacePath"]
            .as_str()
            .or_else(|| plan["originWorkspacePath"].as_str())
            .map(PathBuf::from)
        else {
            return;
        };
        let Ok(canon_root) = fs::canonicalize(&ws_root) else {
            return;
        };
        let criteria = plan["successCriteria"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if criteria.is_empty() {
            return;
        }
        let mut results = Vec::new();
        let mut deterministic_count = 0usize;
        let mut all_deterministic_passed = true;
        let mut has_manual = false;

        for (idx, c) in criteria.iter().enumerate() {
            let cid = c["id"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("c-{}", idx + 1));
            let kind = c["kind"].as_str().unwrap_or("manual");
            if kind == "manual" {
                has_manual = true;
                continue;
            }
            if !matches!(kind, "file-exists" | "file-contains") {
                continue;
            }
            deterministic_count += 1;
            let rel_path = c["path"].as_str().unwrap_or("").trim();
            let confined_target = resolve_confined_criterion_path(&ws_root, &canon_root, rel_path);
            let passed = match (kind, confined_target) {
                ("file-exists", Some(p)) => p.exists(),
                ("file-contains", Some(p)) => {
                    let needle = c["expect"].as_str().unwrap_or("");
                    !needle.is_empty()
                        && fs::read_to_string(&p)
                            .map(|body| body.contains(needle))
                            .unwrap_or(false)
                }
                _ => false,
            };
            if !passed {
                all_deterministic_passed = false;
            }
            let checked_at = now_iso();
            let call_id = format!("verify-{plan_id}-{cid}");
            let ev_id = format!("ev-{call_id}");
            let status_str = if passed { "success" } else { "failed" };
            let grant = json!({
                "grantId": format!("grant-{call_id}"),
                "toolCallId": call_id,
                "granted": true,
                "duration": "once",
                "scope": "local.verify.criterion",
                "decidedAt": checked_at,
            });
            let result_rec = json!({
                "toolCallId": call_id,
                "status": status_str,
                "completedAt": checked_at,
                "outputPreview": {"criterionId": cid, "kind": kind, "passed": passed},
                "evidence": {
                    "evidenceId": ev_id,
                    "toolCallId": call_id,
                    "summary": format!("host verify {kind} {rel_path}: {passed}"),
                    "artifactRefs": [],
                }
            });
            let observed = (HostToolEvidence {
                conversation_id: &conv_id,
                plan_id: Some(&plan_id),
                stream_id: Some("host-verifier"),
                tool_name: "host_verify_criterion",
                capability_id: "local.verify.criterion",
                tool_call_id: &call_id,
                grant: &grant,
                result: &result_rec,
            })
            .project(&self.data_home, None)
            .unwrap_or_default();
            let ev_refs: Vec<String> = observed
                .iter()
                .filter_map(|r| r["evidenceRef"].as_str().map(str::to_owned))
                .collect();
            let mut entry = json!({
                "criterionId": cid,
                "passed": passed,
                "status": if passed { "passed" } else { "failed" },
                "evidenceRefs": ev_refs,
                "hostToolProvenance": observed,
                "checkedAt": checked_at,
            });
            if let Some(first_ref) = ev_refs.first() {
                entry["evidenceRef"] = json!(first_ref);
            }
            results.push(entry);
        }

        if !results.is_empty() {
            plan["criterionResults"] = json!(results);
        }
        if deterministic_count > 0 && !has_manual {
            plan["delegationOrigin"]["independentVerifier"] = json!(if all_deterministic_passed {
                "passed"
            } else {
                "failed"
            });
        }
    }

    pub(super) fn bind_browser_review(
        &self,
        plan: &mut Value,
        conversation: &str,
    ) -> Result<(), ProjectError> {
        if crate::acceptance::browser_review_required(plan) {
            return Ok(());
        }
        let (call, _) = self.conversations.fold_committed(
            conversation,
            || None,
            |found, row, _| {
                if found.is_none() {
                    *found = crate::acceptance::browser_interaction_call(&row).map(str::to_owned);
                }
                Ok(())
            },
        )?;
        if let Some(call) = call {
            plan["delegationOrigin"]["browserInteractionCallId"] = json!(call);
        }
        Ok(())
    }

    pub fn indexed_evidence_refs(&self, plan_id: &str) -> HashSet<String> {
        ToolProvenance::new(&self.data_home)
            .list_for_plan(plan_id, None)
            .map(supervisor_completion_refs)
            .unwrap_or_default()
    }

    pub fn indexed_evidence_refs_for_plan(&self, plan: &Value) -> HashSet<String> {
        let mut refs = ToolProvenance::new(&self.data_home)
            .list_for_plan_record(plan, None)
            .map(supervisor_completion_refs)
            .unwrap_or_default();
        let origin = &plan["delegationOrigin"];
        let (Some(workspace), Some(parent), Some(plan_id), Some(session)) = (
            origin["workspaceId"].as_str(),
            origin["parentConversationId"].as_str(),
            plan["planId"].as_str(),
            origin["sessionId"].as_str(),
        ) else {
            return refs;
        };
        for reference in crate::matter::result_evidence(plan).into_iter().take(1024) {
            let Some(locator) =
                peer_protocol::interactive_result::InteractiveResultReference::parse(&reference)
            else {
                continue;
            };
            if locator.owner.workspace_id != workspace || locator.owner.conversation_id != parent {
                continue;
            }
            if peer_store::read_interactive_result(&self.data_home, &locator).is_ok_and(|result| {
                result.source.plan_id == plan_id
                    && result.source.session_id == session
                    && [
                        Some(parent),
                        plan["conversationId"].as_str(),
                        origin["workerConversationId"].as_str(),
                    ]
                    .contains(&Some(result.source.conversation_id.as_str()))
            }) {
                refs.insert(reference);
            }
        }
        refs
    }

    pub(crate) fn transition_lock_for_matter(
        &self,
    ) -> crate::matter::Result<std::sync::MutexGuard<'_, ()>> {
        self.transition_lock()
            .map_err(|error| crate::matter::MatterError::Rejected(error.code))
    }

    /// Evaluate verification verdict + acceptance decision from canonical plan & host Evidence index,
    /// persisting `resultAcceptance` when either policy auto-accepts or user explicitly confirms.
    pub fn settle_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        reported: bool,
        user_confirm: bool,
        independent_verifier: Option<&str>,
        holds_lease: bool,
    ) -> Result<AcceptanceDecision, ProjectError> {
        self.settle_session_inner(
            workspace_id,
            session_id,
            reported,
            user_confirm,
            independent_verifier,
            holds_lease,
            None,
        )
    }

    pub(crate) fn settle_reported_revision(
        &self,
        workspace_id: &str,
        session_id: &str,
        revision: &str,
        holds_lease: bool,
    ) -> Result<AcceptanceDecision, ProjectError> {
        self.settle_session_inner(
            workspace_id,
            session_id,
            true,
            false,
            None,
            holds_lease,
            Some(revision),
        )
    }

    fn evaluate_result_policy(
        &self,
        workspace_id: &str,
        session_id: &str,
        plan: &mut Value,
        reported: bool,
        user_confirm: bool,
        independent_verifier: Option<&str>,
    ) -> (AcceptanceDecision, String) {
        let evidence = self.indexed_evidence_refs_for_plan(plan);
        let profile = self.profiles.read(workspace_id);
        let policy = if let Some(oid) = plan["delegationOrigin"]["objectiveId"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            self.objective_acceptance_policy(workspace_id, oid)
        } else if profile
            .as_ref()
            .is_some_and(|p| p.acceptance_policy_str() == "confirm")
        {
            "confirm"
        } else {
            "auto"
        };
        let read_only = plan["delegationOrigin"]["readOnly"] == true;
        let changed_files = self.session_changed_files(plan);
        let anchor_text = self.resolve_plan_anchor_text(plan, None);
        let pending_manual_ids: Vec<String> = plan["successCriteria"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let cid = c["id"].as_str().map(str::trim).filter(|s| !s.is_empty())?;
                (c["kind"].as_str() == Some("manual") && !is_manual_criterion_approved(plan, cid))
                    .then(|| cid.to_owned())
            })
            .collect();
        let manual_pending = !pending_manual_ids.is_empty();
        let verifier_state = independent_verifier
            .map(str::to_owned)
            .or_else(|| {
                plan["delegationOrigin"]["independentVerifier"]
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                if read_only {
                    "not_required".to_owned()
                } else {
                    "missing".to_owned()
                }
            });

        // Explicit local-user confirmation of a result_ready session also confirms any
        // pending `manual` DoD criteria once all mechanical/verifier gates have passed.
        if user_confirm
            && manual_pending
            && verifier_state != "failed"
            && crate::acceptance::evaluate_mechanical_close_gate(plan, &evidence).0
        {
            let confirmed_at = now_iso();
            let mut confirmations = plan["manualConfirmations"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            confirmations.push(json!({
                "confirmationId": format!("confirm-result:{session_id}:{confirmed_at}"),
                "kind": "manual_dod",
                "decision": "approve",
                "criterionIds": pending_manual_ids,
                "confirmedBy": "user",
                "decidedAt": confirmed_at,
            }));
            plan["manualConfirmations"] = Value::Array(confirmations);
        }

        let decision = decide_session_acceptance(
            &AcceptanceFacts {
                plan,
                session_id,
                evidence_index: &evidence,
                host_authority: HostAuthorityFacts {
                    independent_verifier: Some(verifier_state.clone()),
                    verifier_model: plan["delegationOrigin"]["verifierModel"]
                        .as_str()
                        .map(str::to_owned),
                    same_family_as_worker: plan["delegationOrigin"]["sameFamilyAsWorker"].as_bool(),
                },
                policy,
                reported,
                read_only,
                changed_files,
                manual_criteria_pending: manual_pending,
                external_side_effects: false,
                irreversible: false,
                out_of_scope_write: false,
                anchor_text: &anchor_text,
                verification_below_floor: false,
            },
            user_confirm,
        );

        (decision, verifier_state)
    }

    pub(crate) fn reviewed_acceptance(
        &self,
        workspace: &str,
        session: &str,
        plan: &Value,
    ) -> Option<Value> {
        if derive_session_status(plan) != "result_ready"
            || !plan["workerResultRevision"].is_string()
        {
            return None;
        }
        let (decision, _) =
            self.evaluate_result_policy(workspace, session, &mut plan.clone(), true, false, None);
        let by = decision.accepted_by?;
        Some(
            json!({"acceptedAt":now_iso(),"acceptedBy":by,"verdictRef":decision.verdict_ref,"mode":decision.mode,"resultRevision":plan["workerResultRevision"]}),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn settle_session_inner(
        &self,
        workspace_id: &str,
        session_id: &str,
        reported: bool,
        user_confirm: bool,
        independent_verifier: Option<&str>,
        holds_lease: bool,
        revision: Option<&str>,
    ) -> Result<AcceptanceDecision, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let mut plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        self.authorize_plan(&plan)?;
        if revision.is_some_and(|expected| {
            plan["updatedAt"] != expected || derive_session_status(&plan) != "result_ready"
        }) {
            return Err(ProjectError::code("session_state_changed"));
        }
        if plan["delegationOrigin"]["phase"] == "verifying" {
            return Err(ProjectError::code("verifier_in_progress"));
        }
        if plan["delegationOrigin"]["supersededBy"].is_string() {
            return Err(ProjectError::code("session_superseded"));
        }
        let plan_id = plan["planId"].as_str().unwrap_or("").to_owned();
        if let Some(worker) = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .map(str::to_owned)
        {
            self.bind_browser_review(&mut plan, &worker)?;
        }
        let (mut decision, verifier_state) = self.evaluate_result_policy(
            workspace_id,
            session_id,
            &mut plan,
            reported,
            user_confirm,
            independent_verifier,
        );
        let already_accepted = plan["resultAcceptance"]["acceptedAt"].as_str().is_some();
        if !already_accepted
            && derive_session_status(&plan) == "result_ready"
            && !crate::matter::MatterService::new(&self.data_home).permits_acceptance(
                self,
                workspace_id,
                &plan,
            )
        {
            decision.accepted_by = None;
            decision.close_gate_passed = false;
            decision.reasons.push("matter_review_required".to_owned());
        }
        let at = now_iso();
        plan["delegationOrigin"]["independentVerifier"] = json!(verifier_state);
        if !already_accepted
            && derive_session_status(&plan) == "result_ready"
            && let Some(ref by) = decision.accepted_by
        {
            plan["resultAcceptance"] = json!({
                "acceptedAt": at,
                "acceptedBy": by,
                "verdictRef": decision.verdict_ref,
                "mode": decision.mode,
            });
            if plan["delegationOrigin"]["matterId"].is_string() {
                plan["resultAcceptance"]["resultRevision"] = plan["workerResultRevision"].clone();
            }
            if plan["status"].as_str() == Some("completed") {
                plan["delegationOrigin"]["phase"] = json!("accepted");
            }
            plan["updatedAt"] = json!(at);
            if plan["delegationOrigin"]["matterId"].is_string() {
                let run = plan["checkpointRun"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("RUN_CLOSED"))?;
                checkpoint::worker_store(&self.data_home)
                    .write(workspace_id, |tx| {
                        tx.accept_worker_result(run, &plan["resultAcceptance"])
                    })
                    .map_err(|_| ProjectError::code("RUN_CLOSED"))?;
            } else {
                self.write_plan(&plan)?;
            }

            if plan["delegationOrigin"]["matterId"].is_null() {
                self.emit_event(
                    workspace_id,
                    "session_verified",
                    session_id,
                    json!({
                        "planId": plan_id,
                        "verdict": decision.verdict.outcome,
                        "acceptedBy": by,
                    }),
                );
            }
        }
        Ok(decision)
    }

    pub fn read_report(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<WorkSessionReport, ProjectError> {
        let plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let evidence = self.indexed_evidence_refs_for_plan(&plan);
        let verdict = compute_verification_verdict(
            &plan,
            &evidence,
            &HostAuthorityFacts {
                independent_verifier: plan["delegationOrigin"]["independentVerifier"]
                    .as_str()
                    .map(str::to_owned),
                verifier_model: plan["delegationOrigin"]["verifierModel"]
                    .as_str()
                    .map(str::to_owned),
                same_family_as_worker: plan["delegationOrigin"]["sameFamilyAsWorker"].as_bool(),
            },
        );
        let worker_cid = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .or_else(|| plan["conversationId"].as_str())
            .unwrap_or(session_id);
        let hydrated = crate::matter::hydrate_worker_output(
            &self.data_home,
            &plan,
            plan["delegationOrigin"]["lastWorkerOutput"]
                .as_str()
                .unwrap_or(""),
        );
        Ok(WorkSessionReport {
            summary: self.summarize(&plan),
            task_brief: crate::direct_handoff::task_text(plan["goal"].as_str().unwrap_or(""))
                .to_owned(),
            delivery_binding: crate::session_projection::session_delivery_binding(&plan),
            working_plan: WorkingPlanStore::new(&self.data_home)
                .read(worker_cid)
                .ok()
                .flatten(),
            evidence_refs: verdict.evidence_refs,
            changed_files: self.session_changed_files(&plan),
            verdict_outcome: verdict.outcome,
            independent_verifier: verdict.independent_verifier,
            worker_output: hydrated.worker_output,
            report_path: hydrated.report_path,
            report_bytes: hydrated.report_bytes,
            diff_path: hydrated.diff_path,
            diff_summary: hydrated.diff_summary,
            pending_agent_question: plan["delegationOrigin"]["agentWaitMessageId"]
                .as_str()
                .and_then(|_| plan["delegationOrigin"]["agentWaitQuestion"].as_str())
                .map(str::to_owned),
            failure_code: plan["failure"]["code"]
                .as_str()
                .or_else(|| plan["delegationOrigin"]["error"].as_str())
                .map(str::to_owned),
            failure_detail: plan["failure"]["message"]
                .as_str()
                .or_else(|| plan["failure"]["detail"].as_str())
                .map(str::to_owned),
        })
    }

    pub(super) fn session_changed_files(&self, plan: &Value) -> Vec<String> {
        if plan["worktreeCleanup"]["status"] == "cleaned" {
            return plan["worktreeCleanup"]["changedFiles"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        let binding = &plan["deliveryBinding"];
        if binding["executionIsolation"] != "worktree" || !worktree::verify_binding(binding) {
            return Vec::new();
        }
        let Some(wt) = binding["worktreePath"].as_str() else {
            return Vec::new();
        };
        let Some(ws) = binding["targetWorkspacePath"].as_str() else {
            return Vec::new();
        };
        let Some(baseline) = binding["baselineCommit"].as_str() else {
            return Vec::new();
        };
        let handle = WorktreeHandle {
            workspace_path: PathBuf::from(ws),
            worktree_path: PathBuf::from(wt),
            repository_root: PathBuf::from(ws),
            branch: binding["branch"].as_str().unwrap_or("").to_owned(),
            target_branch: binding["targetBranch"].as_str().unwrap_or("").to_owned(),
            baseline_commit: baseline.to_owned(),
        };
        self.worktrees.changed_files(&handle)
    }

    pub fn read_verification_detail(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<Value, ProjectError> {
        let plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let evidence = self.indexed_evidence_refs_for_plan(&plan);
        let verdict = compute_verification_verdict(
            &plan,
            &evidence,
            &HostAuthorityFacts {
                independent_verifier: plan["delegationOrigin"]["independentVerifier"]
                    .as_str()
                    .map(str::to_owned),
                verifier_model: plan["delegationOrigin"]["verifierModel"]
                    .as_str()
                    .map(str::to_owned),
                same_family_as_worker: plan["delegationOrigin"]["sameFamilyAsWorker"].as_bool(),
            },
        );
        Ok(json!({
            "sessionId": session_id,
            "planId": plan["planId"],
            "status": derive_session_status(&plan),
            "verdict": verdict,
            "criterionResults": plan["criterionResults"],
            "modelReviews": plan["modelReviews"],
            "verificationReport": plan["verificationReport"],
            "verifierModel": plan["delegationOrigin"]["verifierModel"],
            "sameFamilyAsWorker": plan["delegationOrigin"]["sameFamilyAsWorker"],
            "evidenceRefs": verdict.evidence_refs,
            "changedFiles": self.session_changed_files(&plan),
            "resultAcceptance": plan["resultAcceptance"],
            "deliveryHandoff": crate::acceptance::build_handoff_fact(&plan, session_id)
                .map(|mut fact| {
                    if let Some((matter_id, _)) = crate::matter::bound_matter_ref(&plan)
                        && !crate::matter::MatterService::new(&self.data_home)
                            .is_matter_active(workspace_id, matter_id)
                    {
                        fact.disallow_repair();
                    }
                    fact.handoff
                })
                .unwrap_or_else(|| plan["deliveryHandoff"].clone()),
            "deliveryReview": plan["deliveryReview"],
            "worktreeCleanup": plan["worktreeCleanup"],
        }))
    }
}
