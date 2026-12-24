use super::*;

impl MatterService {
    pub(super) fn note_parent_attention(
        &self,
        scope: &str,
        id: &str,
        wake_kind: &str,
        run_id: &str,
        event_id: &str,
    ) -> Result<()> {
        if wake_kind == "matter_progress" {
            return Ok(());
        }
        let operation = format!("wake-{event_id}");
        self.store.write(scope, |tx| {
            let doc = tx.get(id)?;
            let op = Operation {
                scope,
                id: &operation,
                actor: Actor::Host,
                memory_refs: &[],
            };
            let activity = op.record(
                tx,
                &doc,
                "status_changed",
                "",
                json!({"wakeKind": wake_kind, "runId": run_id}),
            )?;
            tx.notify_task(
                id,
                &activity.activity_id,
                &json!({"sessionId": run_id, "wakeKind": wake_kind}),
            )?;
            Ok(())
        })
    }

    pub fn dispatch_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        turn: &LiveDispatch<'_>,
        args: &Value,
    ) -> Result<Value> {
        self.dispatch_in_turn(supervisor, turn, args, turn.conversation_id)
    }

    pub(crate) fn dispatch_in_turn(
        &self,
        supervisor: &crate::SessionSupervisor,
        turn: &LiveDispatch<'_>,
        args: &Value,
        turn_id: &str,
    ) -> Result<Value> {
        if !turn.holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        if turn.conversation_id.is_empty() || turn.workspace.as_os_str().is_empty() {
            return Err(invalid());
        }
        let request = self.dispatch_request(args)?;
        let raw_isolation = match args.get("isolation") {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_str() {
                Some(
                    s @ ("auto" | "none" | "in_place" | "shared_workspace" | "read_only"
                    | "worktree" | "git_worktree"),
                ) => Some(s),
                _ => return Err(invalid()),
            },
        };
        let delivery: Option<DeliveryContract> = args
            .get("deliveryContract")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| invalid())?;
        if request.access_mode == Some(contract::AccessMode::WorkspaceWrite)
            && (request.workspace_mode_explicit == Some("read_only")
                || raw_isolation == Some("read_only"))
        {
            return Err(invalid());
        }
        let access_mode = if let Some(mode) = request.access_mode {
            mode
        } else if request.workspace_mode_explicit == Some("read_only")
            || raw_isolation == Some("read_only")
        {
            contract::AccessMode::ReadOnly
        } else if request.workspace_mode_explicit.is_some() {
            contract::AccessMode::WorkspaceWrite
        } else if delivery == Some(DeliveryContract::ResearchReport) {
            contract::AccessMode::ReadOnly
        } else {
            contract::AccessMode::WorkspaceWrite
        };
        let read_only = access_mode == contract::AccessMode::ReadOnly;
        let explicit_binding = match (
            request.workspace_binding,
            raw_isolation,
            request.workspace_mode_explicit,
        ) {
            (Some(contract::WorkspaceBinding::InPlace), _, _) => Some("none"),
            (Some(contract::WorkspaceBinding::GitWorktree), _, _) => Some("worktree"),
            (None, Some("none" | "in_place" | "shared_workspace" | "read_only"), _) => Some("none"),
            (None, Some("worktree" | "git_worktree"), _) => Some("worktree"),
            (None, None | Some("auto"), Some("in_place" | "shared_workspace" | "read_only")) => {
                Some("none")
            }
            (None, None | Some("auto"), Some("git_worktree")) => Some("worktree"),
            _ => None,
        };
        let is_global_sandbox = turn
            .workspace
            .canonicalize()
            .ok()
            .is_some_and(|root| crate::global_bot::non_git_sandbox(&self.home, &root));
        let isolation = match explicit_binding {
            Some("none") => "none",
            Some("worktree") => "worktree",
            _ => {
                if read_only
                    || is_global_sandbox
                    || (matches!(
                        request.task_kind,
                        Some(
                            contract::TaskKind::General
                                | contract::TaskKind::Ops
                                | contract::TaskKind::Research
                        )
                    ) && request.target_repo.is_none()
                        && request.base_ref.is_none())
                {
                    "none"
                } else {
                    "auto"
                }
            }
        };
        let mut runtime_spec = match args.get("runtimeSpec").filter(|value| !value.is_null()) {
            Some(value) => Some(
                serde_json::from_value::<peer_protocol::runtime_harness::WorkerRuntimeSpec>(
                    value.clone(),
                )
                .map_err(|_| invalid())?,
            ),
            None => None,
        };
        let required: Vec<String> = match args.get("requiredCapabilities") {
            None => Vec::new(),
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| invalid())?,
        };
        if required.len() > 24 {
            return Err(invalid());
        }
        let mut fingerprint = json!({
            "parallel_split":args["parallel_split"],"subgoalId":args["subgoalId"],"title": request.title,
            "goal": request.goal,
            "constraints": request.constraints,
            "doneMeans": request.done_means,
            "specBody": request.spec_body,
            "instruction": request.instruction,
            "workspaceMode": request.workspace_mode,
            "targetRepo": request.target_repo,
            "baseRef": request.base_ref,
            "baseSha": request.base_sha,
            "isolation": args["isolation"].as_str().unwrap_or("auto"),
            "runtimeSpec": args.get("runtimeSpec").cloned().unwrap_or(Value::Null),
        });
        if let Some(id) = args.get("profile") {
            fingerprint["profile"] = id.clone();
        }
        if let Some(wt) = request.worker_title {
            fingerprint["workerTitle"] = json!(wt);
        }
        if let Some(value) = delivery {
            fingerprint["deliveryContract"] = json!(value);
        }
        if let Some(value) = request.task_kind {
            fingerprint["taskKind"] = json!(value);
        }
        if let Some(value) = request.access_mode {
            fingerprint["accessMode"] = json!(value);
        }
        if let Some(value) = request.workspace_binding {
            fingerprint["workspaceBinding"] = json!(value);
        }
        if !required.is_empty() {
            fingerprint["requiredCapabilities"] = json!(required);
        }
        if let Some(mut receipt) = self.replay(turn.scope, request.operation_id, &fingerprint)? {
            let plan = receipt["runId"]
                .as_str()
                .and_then(|run| supervisor.find_plan_by_session(turn.scope, run));
            if isolation == "worktree"
                || plan
                    .as_ref()
                    .is_some_and(|plan| plan["deliveryBinding"]["requestedIsolation"] == "worktree")
            {
                require_worktree_receipt(&mut receipt, plan.as_ref());
            }
            return Ok(receipt);
        }
        if isolation == "none" && delivery == Some(DeliveryContract::CodePatch) {
            return Err(MatterError::Rejected(
                "delivery_requires_authorized_worktree",
            ));
        }
        if !read_only && delivery == Some(DeliveryContract::ResearchReport) {
            return Err(MatterError::Rejected("research_report_requires_read_only"));
        }
        supervisor
            .check_delegation_capabilities(read_only, &required)
            .map_err(MatterError::RuntimeRejected)?;
        let roster =
            crate::subagent_roster::select(&self.home, turn.scope, args, &mut runtime_spec)
                .map_err(MatterError::RuntimeRejected)?;
        let worktree_target = supervisor
            .admit_matter_dispatch(
                (turn.scope, turn.workspace),
                isolation,
                read_only,
                (request.target_repo, request.base_ref),
                runtime_spec.as_ref(),
            )
            .map_err(MatterError::RuntimeRejected)?;
        let expects_worktree = worktree_target.is_some();
        let workspace_binding = if expects_worktree {
            contract::WorkspaceBinding::GitWorktree
        } else {
            contract::WorkspaceBinding::InPlace
        };
        let effective_task_kind = request.task_kind.unwrap_or(if read_only {
            contract::TaskKind::Research
        } else if expects_worktree {
            contract::TaskKind::Code
        } else {
            contract::TaskKind::General
        });
        let effective_delivery = delivery.unwrap_or(if read_only {
            DeliveryContract::ResearchReport
        } else if !expects_worktree
            || matches!(
                effective_task_kind,
                contract::TaskKind::General | contract::TaskKind::Ops
            )
        {
            DeliveryContract::ConditionalFix
        } else {
            DeliveryContract::CodePatch
        });
        let mut root = ExecutionContract::root_orthogonal(
            effective_task_kind,
            access_mode,
            workspace_binding,
            effective_delivery,
            request.operation_id,
        )?;
        root.validate_delivery(expects_worktree)?;
        root.capability_ceiling.extend(required.iter().cloned());
        let contract = build_contract(None, ContractRequest::Dispatch(root), turn.holds_lease)?;
        let key = crate::sha256_json(&json!([
            turn_id,
            turn.anchors.first(),
            worktree_target
                .as_deref()
                .or(request.target_repo)
                .unwrap_or("<none>"),
            contract.get().kind,
            contract.get().delivery(),
            args["subgoalId"].as_str(),
            (args["parallel_split"] == true || turn.anchors.is_empty())
                .then_some(request.operation_id)
        ]));
        if let Some(mut existing) = self.store.write(turn.scope, |tx| {
            tx.reserve_dispatch(
                &key,
                request.operation_id,
                &crate::sha256_json(&fingerprint),
            )
        })? {
            existing["deduped"] = json!(true);
            existing["code"] = json!("active_dispatch");
            existing["reason"] = json!("active_dispatch");
            existing["actionableHint"] = json!(
                "An active dispatch slot already exists for this turn and target. To launch another independent read-only investigation in the same turn, pass parallel_split=true or a distinct subgoalId."
            );
            if existing["pending"] == true {
                existing["ok"] = json!(true);
                return Ok(existing);
            }
            return self.remember(turn.scope, request.operation_id, &fingerprint, existing);
        }
        let created = self.create_user(
            turn.scope,
            &create_operation(request.operation_id),
            Brief {
                title: request.title.to_owned(),
                goal: request.goal.to_owned(),
                constraints: request.constraints.clone(),
                done_means: DoneMeans::Text(request.done_means.clone()),
            },
        )?;
        let matter_id = created.receipt["matterId"]
            .as_str()
            .ok_or_else(invalid)?
            .to_owned();
        let files = MatterFiles::new(&self.home);
        let written = files
            .write_spec(
                &matter_id,
                1,
                &render_spec(&request, contract.get().delivery()),
            )
            .map_err(file_error)?;
        self.register(turn.scope, &matter_id, "spec", "", 1, &written)?;
        let doc = self.store.read(turn.scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?.get(&matter_id)
        })?;
        let criteria = super::super::execution::criteria_from_brief(&doc)?;
        let execution_mode: &'static str = if read_only {
            "read_only_research"
        } else {
            "write"
        };
        let instruction: String = request
            .instruction
            .unwrap_or("Carry out the Matter goal.")
            .chars()
            .take(500)
            .collect();
        let absolute = files.managed_path(&matter_id, &written.relative_path).ok();
        let brief = super::super::spec_files::specification_brief(
            &format!(
                "deliveryContract={}\n{instruction}",
                json!(contract.get().delivery())
            ),
            &written.relative_path,
            &written.sha256,
            absolute.as_deref(),
        );
        let anchors = if turn.anchors.is_empty() {
            vec![request.operation_id.to_owned()]
        } else {
            turn.anchors.to_vec()
        };
        let worker_title =
            peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
                explicit_worker_title: request.worker_title,
                matter_title: Some(request.title),
                instruction: request.instruction,
                sibling_run_count: 1,
                engine_label: runtime_spec.as_ref().map(|s| s.instance_id.as_str()),
                ..Default::default()
            });
        let summary = supervisor
            .spawn_matter_session(
                crate::SpawnSessionRequest {
                    workspace_id: turn.scope.to_owned(),
                    workspace_path: turn.workspace.to_owned(),
                    parent_conversation_id: turn.conversation_id.to_owned(),
                    anchor_message_ids: anchors,
                    input_id: request.operation_id.to_owned(),
                    surface: supervisor.surface_str().to_owned(),
                    title: worker_title.chars().take(60).collect(),
                    brief,
                    kind: contract.get().kind.clone(),
                    read_only: execution_mode != "write",
                    resource_tags: Vec::new(),
                    required_capabilities: required,
                    success_criteria: criteria,
                    priority: "normal".to_owned(),
                    depends_on: Vec::new(),
                    supersedes: None,
                    objective_id: None,
                    isolation: if expects_worktree {
                        if isolation == "auto" {
                            "auto"
                        } else {
                            "worktree"
                        }
                    } else {
                        "none"
                    }
                    .to_owned(),
                    target_repo: worktree_target.or_else(|| request.target_repo.map(str::to_owned)),
                    base_ref: request.base_ref.map(str::to_owned),
                    runtime_spec,
                    worker_model_selection: Value::Null,
                },
                RunBinding {
                    roster,
                    requested_contract: Some(contract.get().clone()),
                    matter_id: matter_id.clone(),
                    operation_id: request.operation_id.to_owned(),
                    brief_revision: doc["briefRevision"].as_u64().unwrap_or(1),
                    execution_mode,
                    review_commit: None,
                    context_handoff: None,
                    handoff_commit: None,
                    worker_title: Some(worker_title),
                },
                args["requireIndependentVerifier"] == true,
                None,
            )
            .map_err(MatterError::RuntimeRejected)?;
        let plan = supervisor
            .find_plan_by_session(turn.scope, &summary.session_id)
            .ok_or(MatterStoreError::NotFound)?;
        let mut receipt = self.record_supervised_run(SupervisedRun {
            activation: None,
            contract: &contract,
            scope: turn.scope,
            matter_id: &matter_id,
            summary: &summary,
            plan: &plan,
            execution_mode,
            operation: request.operation_id,
            spec: &written,
            previous: None,
        })?;
        let worktree_required =
            expects_worktree || plan["deliveryBinding"]["requestedIsolation"] == "worktree";
        if worktree_required {
            require_worktree_receipt(&mut receipt, Some(&plan));
        }
        self.store.write(turn.scope, |tx| {
            tx.finish_dispatch(&key, request.operation_id, &receipt)
        })?;
        self.remember(turn.scope, request.operation_id, &fingerprint, receipt)
    }
}
impl MatterService {
    pub(super) fn live_runs_for_session(
        read: &MatterRead<'_>,
        matter_id: &str,
        session_id: &str,
    ) -> Result<Vec<Value>> {
        const PAGE_SIZE: u32 = 100;
        let mut matched = Vec::new();
        for offset in (0..).step_by(PAGE_SIZE as usize) {
            let page = read.runs(matter_id, offset, PAGE_SIZE, true)?;
            let last_page = page.len() < PAGE_SIZE as usize;
            matched.extend(
                page.into_iter()
                    .filter(|run| run["sessionId"].as_str() == Some(session_id)),
            );
            if last_page {
                break;
            }
        }
        Ok(matched)
    }

    pub(super) fn record_supervised_run(&self, run: SupervisedRun<'_>) -> Result<Value> {
        let SupervisedRun {
            activation,
            contract,
            scope,
            matter_id,
            summary,
            plan,
            execution_mode,
            operation,
            spec,
            previous,
        } = run;
        let session_id = &summary.session_id;
        let binding = &plan["deliveryBinding"];
        let worktree = binding["worktreePath"].as_str().or_else(|| {
            (binding["effectiveIsolation"] == "none")
                .then(|| binding["executionRoot"].as_str())
                .flatten()
        });
        let base_sha = binding["baselineCommit"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| worktree.map(|path| head_sha(Path::new(path))))
            .filter(|sha| !sha.is_empty());
        let base_ref = plan["deliveryBinding"]["baseRef"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        let mut frozen = contract.get().clone();
        if previous.is_none()
            && (binding["executionIsolation"] == "worktree" || binding["repoKey"].is_string())
        {
            frozen.target_repo = binding["repoKey"].as_str().map(str::to_owned);
            frozen.base_ref = base_sha.clone().or_else(|| {
                let root = Path::new(binding["executionRoot"].as_str()?);
                root.join(".git")
                    .exists()
                    .then(|| head_sha(root))
                    .filter(|v| !v.is_empty())
            });
            if binding["executionIsolation"] == "worktree" {
                frozen.isolation = Isolation::Worktree
            }
        }
        let new_root = activation
            .as_ref()
            .is_some_and(|activation| activation.new_root);
        let parent_digest = if let Some(previous) = previous.as_deref().filter(|_| !new_root) {
            Some(
                self.store
                    .read(scope, |read| {
                        read.ok_or(MatterStoreError::NotFound)?
                            .execution_contract(previous)
                    })?
                    .map(|v| crate::sha256_json(&v))
                    .ok_or(MatterError::Rejected("contract_missing"))?,
            )
        } else {
            None
        };
        let digest = crate::sha256_json(&json!(frozen));
        let worker_title = plan["delegationOrigin"]["workerTitle"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| plan["title"].as_str().filter(|s| !s.trim().is_empty()))
            .map(str::to_owned);
        let meta = json!({"deliveryContract":frozen.delivery(),"executionContract":frozen,"contractDigest":digest,"parentContractDigest":parent_digest,
            "runId": session_id,
            "sessionId": session_id,
            "workerTitle": worker_title,
            "epoch": plan["delegationOrigin"]["followUpEpoch"].as_u64().unwrap_or(0),
            "executionMode": execution_mode,
            "closed": false,
            "unknownOutcome": false,
            "externalSessionAlive": false,
            "baseSha": base_sha,
            "baseRef": base_ref,
            "worktree": worktree,
            "worktreeIdentity": plan["deliveryBinding"]["worktreePath"]
                .as_str()
                .and_then(|path| peer_store::matter::matter_directory_identity(Path::new(path))),
            "runtimeIdentity": plan["delegationOrigin"]["workerRuntimeSelection"],
            "previousRunId": previous,
        });
        let files = MatterFiles::new(&self.home);
        files
            .write_run_meta(matter_id, session_id, &meta.to_string())
            .map_err(file_error)?;
        let started_id = event_id(
            operation,
            if previous.is_some() { "handoff" } else { "run" },
        );
        let mut started = CollaborationEvent {
            kind: if previous.is_some() {
                "handoff_run"
            } else {
                "run_started"
            },
            role: "host",
            author: "host",
            run_id: Some(session_id.to_owned()),
            reply_to: None,
            blocking: false,
            body: if previous.is_some() {
                "Run handoff recorded."
            } else if summary.status == "blocked" {
                "Run recorded."
            } else {
                "Run started."
            },
            payload: json!({"executionContract":frozen,"contractDigest":digest,"parentContractDigest":parent_digest,
                "runId": session_id,
                "sessionId": session_id,
                "workerTitle": worker_title,
                "previousRunId": previous,
            }),
            artifact_path: Some(spec.relative_path.clone()),
            artifact_sha: Some(spec.sha256.clone()),
            event_id: &started_id,
        };
        let mut started_row = None;
        self.with_doc(scope, matter_id, |tx, doc| {
            if previous.is_none() {
                doc["initialExecutionContract"] = json!(frozen);
            }
            if let Some(previous_id) = previous.as_deref() {
                require_active(doc)?;
                let successor::Activation {
                    fingerprint, pack, ..
                } = activation.ok_or_else(invalid)?;
                if doc["pendingHandoff"]["phase"] != "stopping_old"
                    || doc["pendingHandoff"]["request"]["activeRunId"] != doc["activeRunId"]
                    || doc["pendingHandoff"]["request"]["lease"]
                        != json!(tx.handoff_lease_fence(matter_id, previous_id)?)
                    || doc["pendingHandoff"]["request"]["previous"] != previous_id
                    || doc["pendingHandoff"]["request"]["briefRevision"] != doc["briefRevision"]
                    || doc["pendingHandoff"]["request"]["contractDigest"] != digest
                    || !tx.advance_successor(
                        previous_id,
                        operation,
                        "activated",
                        Some(session_id),
                    )?
                {
                    return Err(MatterError::Rejected("handoff_conflict"));
                }
                if doc["pendingHandoff"]["request"]["ownerApproved"] == true {
                    started.role = "owner";
                    started.author = "owner";
                } else {
                    started.payload["retryBaseline"] =
                        self.retry_baseline(tx, matter_id, Some(previous_id))?;
                }
                doc["pendingHandoff"]["phase"] = json!("activated");
                doc["pendingHandoff"]["fingerprint"] = fingerprint.clone();
                doc["pendingHandoff"]["pack"] = pack.clone();
                doc["pendingHandoff"]["next"] = json!(session_id);
                doc["pendingHandoff"]["baseSha"] = json!(base_sha);
                // Never infer a cancelled Worker from a handoff request.
                // Only the terminal ledger can close the old execution.
                tx.activate_prepared_successor(matter_id, previous_id, operation, session_id)?;
            }
            let mut run = super::super::execution::run_fact(
                plan,
                summary,
                execution_mode,
                doc["briefRevision"].as_u64().unwrap_or(1),
            );
            run["executionContract"] = json!(frozen);
            let epoch = meta["epoch"].as_u64().unwrap_or(0);
            if previous.is_some() && doc["candidateReview"]["candidate"].is_object() {
                doc["candidateReview"]["phase"] =
                    json!(peer_protocol::project_matter::MatterReviewPhase::RevisionRequested);
            }
            let reserved = tx.run(matter_id, session_id, epoch)?;
            let blocked = reserved["state"] == "blocked"
                && plan["checkpointRun"].is_null()
                && reserved["planId"] == plan["planId"]
                && reserved["preparationAttempt"] == plan["preparationAttempt"];
            if !blocked {
                if reserved["state"] != "queued" || reserved["runId"] != plan["checkpointRun"] {
                    return Err(MatterError::Rejected("handoff_conflict"));
                }
                activate_run(doc, reserved["runId"].as_str().ok_or_else(invalid)?)?;
            }
            let started_exists = tx.matter_event(matter_id, &started_id)?.is_some();
            if !blocked && !started_exists {
                started_row = Some(tx.append_matter_event(matter_id, started.into())?);
            }
            super::super::execution::record_run_blocker(tx, matter_id, &run, None)?;
            if !started_exists && run["state"] == "blocked" {
                let op = Operation {
                    scope,
                    id: operation,
                    actor: Actor::Host,
                    memory_refs: &[],
                };
                let activity = op.record(tx, doc, "status_changed", "", run.clone())?;
                tx.notify_task(
                    matter_id,
                    &activity.activity_id,
                    &json!({"reason":"dispatch_blocked"}),
                )?;
            }
            Ok(())
        })?;
        if let Some(row) = started_row {
            self.mirror_event(matter_id, &row);
        }
        let detail = self.get(scope, matter_id, &DetailPage::default())?;
        Ok(json!({
            "ok": true,
            "deduped": false,
            "matterId": matter_id,
            "runId": session_id,
            "sessionId": session_id,
            "revision": detail["matter"]["revision"],
            "lifecycleState": detail["matter"]["lifecycleState"],
            "waitingOn": detail["matter"]["waitingOn"],
            "specArtifact": pointer("spec", spec),
            "worktree": worktree,
            "baseSha": base_sha,
        }))
    }
}
