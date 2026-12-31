use super::*;

impl SessionSupervisor {
    /// Spawn a delegated work session: freezes memory snapshot, creates child conversation
    /// + canonical GoalPlan + optional isolated worktree + optional plan approval gate.
    pub fn spawn_session(
        &self,
        req: SpawnSessionRequest,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.spawn_session_with_handoff(req, holds_lease, None)
    }

    pub(crate) fn spawn_session_with_handoff(
        &self,
        req: SpawnSessionRequest,
        holds_lease: bool,
        handoff: Option<DelegationHandoff>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let creation = super::standalone::Creation::new(req);
        self.create_session(&creation, holds_lease, handoff)
    }

    pub(super) fn create_session(
        &self,
        creation: &super::standalone::Creation,
        holds_lease: bool,
        handoff: Option<DelegationHandoff>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let mut req = creation.request.clone();
        if let Some(op) = creation.operation.get() {
            let id = checkpoint::worker_store(&self.data_home)
                .require(
                    &req.workspace_id,
                    peer_store::matter::MatterQuery::standalone_created(op.clone()),
                )
                .map_err(|_| super::standalone::lost())?;
            let plan = self.read_plan(&id)?;
            self.authorize_plan(&plan)?;
            return Ok(self.summarize(&plan));
        }
        if let Some((_, l)) = self.registered_bot_parent(&req.workspace_id)? {
            let profile = self
                .profiles
                .read(&req.workspace_id)
                .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
            if req.parent_conversation_id == l
                || Some(&req.parent_conversation_id) == profile.agent_conversation_id.as_ref()
            {
                req.parent_conversation_id = l;
            } else if self
                .conversations
                .read_metadata(&req.parent_conversation_id)?
                .metadata
                .is_none_or(|m| {
                    m["workspaceId"] != req.workspace_id
                        || !matches!(
                            m["role"].as_str(),
                            Some("work_session" | "group_speaker" | "routine_run" | "bus_delivery")
                        )
                })
            {
                return Err(ProjectError::code("OUT_OF_SCOPE"));
            }
        }
        self.create_plan(req, None, None, None, None, handoff, Some(creation))
    }

    pub(crate) fn matter_parent(
        &self,
        scope: &str,
        target: &str,
        _invoking: &str,
    ) -> Result<String, ProjectError> {
        use peer_store::matter::MatterStore;
        let invalid = || ProjectError::code("coordination_binding_invalid");
        let bot = self
            .profiles
            .read_strict(scope)?
            .filter(|p| p.is_active())
            .and_then(|p| p.registration_id)
            .ok_or_else(invalid)?;
        MatterStore::new(&self.data_home)
            .require(
                scope,
                peer_store::matter::MatterQuery::matter_logical_parent(&bot, target),
            )
            .map_err(|_| invalid())
    }

    pub(crate) fn spawn_matter_session(
        &self,
        mut req: SpawnSessionRequest,
        binding: crate::matter::RunBinding,
        require_independent_verifier: bool,
        handoff: Option<DelegationHandoff>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let _transition = self.transition_lock()?;
        req.parent_conversation_id = self.matter_parent(
            &req.workspace_id,
            &binding.matter_id,
            &req.parent_conversation_id,
        )?;
        peer_store::matter::MatterStore::new(&self.data_home)
            .require(
                &req.workspace_id,
                peer_store::matter::MatterQuery::has_unreconciled_fence(&binding.matter_id),
            )
            .map_err(crate::matter::MatterError::from)
            .and_then(crate::orchestration::workbench::check_fence)
            .map_err(crate::matter::MatterError::project_error)?;
        self.spawn_session_impl(
            req,
            None,
            None,
            None,
            Some((binding, require_independent_verifier)),
            handoff,
        )
    }

    pub(super) fn spawn_session_impl(
        &self,
        req: SpawnSessionRequest,
        retry: Option<(u64, &Value)>,
        fresh_followup_attachments: Option<&[Value]>,
        dispatch: Option<parent_coordination::ParentDispatch>,
        matter: Option<(crate::matter::RunBinding, bool)>,
        handoff: Option<DelegationHandoff>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.create_plan(
            req,
            retry,
            fresh_followup_attachments,
            dispatch,
            matter,
            handoff,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn create_plan(
        &self,
        mut req: SpawnSessionRequest,
        retry: Option<(u64, &Value)>,
        fresh_followup_attachments: Option<&[Value]>,
        dispatch: Option<parent_coordination::ParentDispatch>,
        mut matter: Option<(crate::matter::RunBinding, bool)>,
        handoff: Option<DelegationHandoff>,
        creation: Option<&super::standalone::Creation>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if req.anchor_message_ids.is_empty() {
            return Err(ProjectError::new(
                "invalid_input",
                "anchorMessageIds must contain at least one valid user message anchor",
            ));
        }
        if req.title.trim().is_empty() || req.title.chars().count() > 60 {
            return Err(ProjectError::new(
                "invalid_input",
                "title is required and must be at most 60 characters",
            ));
        }
        if req.brief.trim().is_empty()
            || req.brief.chars().count()
                > if fresh_followup_attachments.is_some() {
                    11_000
                } else {
                    4_000
                }
        {
            return Err(ProjectError::new(
                "invalid_input",
                "brief is required and must be at most 4000 characters",
            ));
        }
        if req.success_criteria.is_empty()
            || req.success_criteria.len() > peer_protocol::project_matter::MAX_MATTER_CRITERIA
        {
            return Err(ProjectError::new(
                "invalid_input",
                "successCriteria must contain between 1 and 8 items",
            ));
        }
        let previous = req
            .supersedes
            .as_deref()
            .and_then(|session| self.find_plan_by_session(&req.workspace_id, session));
        let mut runtime_handoff = None;
        if let Some(previous) = &previous {
            if external_worker::external(previous)
                && (previous["delegationOrigin"]["runtimeOutcome"] == "unknown"
                    || derive_session_status(previous) == "awaiting_outcome")
            {
                return Err(ProjectError::code("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
            }
            if let Some(requested) = &req.runtime_spec {
                if let Some((binding, _)) = matter.as_mut()
                    && previous["delegationOrigin"]["matterId"] == binding.matter_id
                {
                    let source = previous["delegationOrigin"]["workerRuntimeSelection"]["binding"]
                        ["instanceId"]
                        .as_str()
                        .unwrap_or("peer-builtin");
                    if source != requested.instance_id {
                        // The Matter host supplies the file-backed brief. Recheck the
                        // same source plan after stop and keep the old checkout lineage.
                        self.guard_handoff_plan(previous)?;
                        let old = &previous["deliveryBinding"];
                        let old_repo = old["repoKey"].as_str();
                        if req.target_repo.as_deref() != old_repo {
                            return Err(ProjectError::code("HANDOFF_WORKTREE_SCOPE_CHANGED"));
                        }
                        let revision = crate::worktree::candidate_worktree_revision(old)
                            .filter(|revision| revision["clean"] == true)
                            .ok_or_else(|| {
                                ProjectError::code("HANDOFF_BLOCKED_WORKTREE_UNSETTLED")
                            })?;
                        binding.handoff_commit = revision["commit"].as_str().map(str::to_owned);
                    }
                } else {
                    runtime_handoff = self.prepare_session_runtime_handoff(
                        &req.workspace_id,
                        previous,
                        requested,
                    )?;
                }
            } else if retry.is_none()
                && worker_slot_is_unspecified(&req.worker_model_selection)
                && previous["delegationOrigin"]["matterId"].as_str()
                    == matter
                        .as_ref()
                        .map(|(binding, _)| binding.matter_id.as_str())
                && let Some(inherited) = self.inherited_worker_effort(previous)?
            {
                req.runtime_spec = Some(inherited);
            } else if let Some(binding) =
                previous["delegationOrigin"]["workerRuntimeSelection"].get("binding")
                && let Some(id) = binding["instanceId"].as_str()
            {
                req.runtime_spec = Some(peer_protocol::runtime_harness::WorkerRuntimeSpec {
                    instance_id: id.to_owned(),
                    model: binding["model"].as_str().map(str::to_owned),
                    effort: binding["effort"].as_str().map(str::to_owned),
                });
            }
        }
        if let Some(handoff) = &runtime_handoff
            && handoff.commit.is_some()
        {
            if req.target_repo.is_some() && req.target_repo != handoff.repo_key {
                return Err(ProjectError::code("HANDOFF_WORKTREE_SCOPE_CHANGED"));
            }
            req.target_repo.clone_from(&handoff.repo_key);
        }
        self.check_delegation_capabilities(req.read_only, &req.required_capabilities)?;
        let roster = if creation.is_some()
            && matter.is_none()
            && req.supersedes.is_none()
            && retry.is_none()
            && fresh_followup_attachments.is_none()
            && runtime_handoff.is_none()
            && worker_slot_is_unspecified(&req.worker_model_selection)
        {
            crate::subagent_roster::select_unnamed(
                &self.data_home,
                &req.workspace_id,
                &mut req.runtime_spec,
            )?
        } else {
            None
        };
        let (selection, task_policy) = self.resolve_worker_selection_for_isolation(
            &req.workspace_id,
            req.runtime_spec.as_ref(),
            req.read_only,
            req.isolation != "none",
        )?;
        if selection.origin.is_some()
            && (retry.is_some()
                || req.supersedes.is_some()
                || fresh_followup_attachments.is_some()
                || runtime_handoff.is_some()
                || dispatch.is_some())
        {
            // A replacement plan cannot adopt a previous execution or its queued payload.
            return Err(ProjectError::code("worker_delivery_unconfirmed"));
        }
        let external = selection.binding.kind != peer_protocol::runtime_harness::RuntimeKind::Peer;
        // Only this initial read-only Peer subset can produce a new claim.
        // Other plans retain their normal preparation and cannot start from a scan.
        let isolated = selection.origin.is_some() && matter.is_none() && !external && req.read_only;
        let op = if isolated {
            let owner = creation.ok_or_else(super::standalone::lost)?;
            let id = uuid::Uuid::new_v4().to_string();
            owner
                .operation
                .set(id.clone())
                .map_err(|_| super::standalone::lost())?;
            Some(id)
        } else {
            None
        };
        let brief = if external && matter.is_some() {
            crate::matter::spec_files::specification_assignment(&req.brief)
        } else {
            std::borrow::Cow::Borrowed(req.brief.as_str())
        };
        let brief = brief.as_ref();
        let at = now_iso();

        let plan_id = format!(
            "plan-{}{}",
            if matter.is_some() { "matter-" } else { "" },
            uuid::Uuid::new_v4()
        );
        if !matches!(req.isolation.as_str(), "auto" | "none" | "worktree") {
            return Err(ProjectError::code("invalid_input"));
        }
        // Explicit baseRef wins. A stored per-repo default is used only when dispatch omits one.
        // None keeps bind()'s existing checkout HEAD inference.
        let dispatch_base = crate::git_baselines::resolve_dispatch_base(
            &self.data_home,
            &req.workspace_id,
            req.target_repo.as_deref(),
            req.base_ref.as_deref(),
        );
        let canonical_ws = req
            .workspace_path
            .canonicalize()
            .unwrap_or_else(|_| req.workspace_path.clone());
        let delivery_binding = if !self
            .workspace_binding_current(&req.workspace_id, &req.workspace_path)
        {
            let mut binding = json!({"requestedIsolation":req.isolation});
            worktree::block_binding(&mut binding, "discovery", "target_not_authorized");
            binding
        } else if let Some(commit) = matter
            .as_ref()
            .and_then(|(binding, _)| binding.handoff_commit.as_deref())
            .or_else(|| {
                runtime_handoff
                    .as_ref()
                    .and_then(|handoff| handoff.commit.as_deref())
            })
        {
            let frozen_base = matter
                .as_ref()
                .and_then(|(binding, _)| {
                    binding
                        .requested_contract
                        .as_ref()
                        .and_then(|c| c.base_ref.as_deref())
                })
                .filter(|b| !b.is_empty());
            let baseline = match frozen_base {
                Some(base) => Baseline::HandoffFrom {
                    base,
                    head: commit,
                    reference: req.base_ref.as_deref(),
                },
                None => Baseline::Handoff(commit),
            };
            self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                "worktree",
                req.target_repo.as_deref(),
                baseline,
            )
        } else if let Some(commit) = matter
            .as_ref()
            .and_then(|(binding, _)| binding.review_commit.as_deref())
        {
            self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                &req.isolation,
                req.target_repo.as_deref(),
                Baseline::Frozen(commit),
            )
        } else if req.isolation == "worktree" {
            self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                "worktree",
                req.target_repo.as_deref(),
                Baseline::Named(dispatch_base.as_deref()),
            )
        } else if req.read_only && (req.target_repo.is_some() || req.base_ref.is_some()) {
            let mut binding = self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                "none",
                req.target_repo.as_deref(),
                Baseline::Named(dispatch_base.as_deref()),
            );
            binding["requestedIsolation"] = json!(req.isolation);
            binding
        } else if req.read_only {
            worktree::in_place_binding(&req.isolation, &req.workspace_path)
        } else if req.isolation == "none" && req.target_repo.is_none() && req.base_ref.is_none() {
            worktree::in_place_binding(&req.isolation, &canonical_ws)
        } else {
            self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                &req.isolation,
                req.target_repo.as_deref(),
                Baseline::Named(dispatch_base.as_deref()),
            )
        };
        if let Some((_, predecessor)) = retry {
            let prior = &predecessor["deliveryBinding"];
            if prior["executionIsolation"] == "worktree"
                && delivery_binding["isolationDiagnostic"]["stage"] == "prepare"
                && (prior["baselineCommit"] != delivery_binding["baselineCommit"]
                    || prior["targetBranch"] != delivery_binding["targetBranch"])
            {
                return Err(ProjectError::code("retry_workspace_changed"));
            }
        }
        let blocked = delivery_binding["isolationDiagnostic"].is_object();
        let lease_mode = if req.read_only {
            crate::matter::path_lease::PathLeaseMode::ReadOnly
        } else {
            crate::matter::path_lease::PathLeaseMode::Write
        };
        let in_place_lease_root = (!blocked && delivery_binding["executionIsolation"] == "none")
            .then(|| {
                delivery_binding["executionRoot"]
                    .as_str()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| canonical_ws.clone())
            });
        if let Some(root) = in_place_lease_root.as_deref() {
            self.path_leases.check_conflict(
                root,
                Some(&req.workspace_path),
                lease_mode,
                req.supersedes.as_deref(),
            )?;
        }

        let conv = self.conversations.create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: req.title.trim(),
                workspace_id: &req.workspace_id,
                workspace_path: req.workspace_path.to_str(),
                role: "work_session",
                parent_conversation_id: Some(&req.parent_conversation_id),
                mode: "goal",
                created_at: &at,
            },
            None,
            None,
        )?;
        let session_id = conv["id"]
            .as_str()
            .ok_or_else(|| ProjectError::code("CONVERSATION_CREATE_FAILED"))?
            .to_owned();
        let provisional_path_lease = if let Some(root) = in_place_lease_root.as_deref() {
            let matter_id = matter
                .as_ref()
                .map(|(binding, _)| binding.matter_id.as_str());
            Some(self.path_leases.acquire_provisional(
                root,
                Some(&req.workspace_path),
                lease_mode,
                matter_id,
                &session_id,
                req.supersedes.as_deref(),
            )?)
        } else {
            None
        };

        let mut memory_query = format!("{} {brief}", req.title);
        for path in req
            .success_criteria
            .iter()
            .filter_map(|criterion| criterion.path.as_deref())
            .chain(req.target_repo.as_deref())
        {
            memory_query.push(' ');
            memory_query.push_str(path);
        }
        let snapshot =
            if selection.binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer {
                crate::memory::worker::freeze(
                    &self.data_home,
                    &req.workspace_id,
                    &req.workspace_path,
                    &memory_query,
                    &plan_id,
                    &session_id,
                )?
            } else {
                None
            };
        // Append the delegated brief as the opening user message in the child conversation.
        self.conversations.append_message_idempotent(
            &session_id,
            &json!({
                "id": format!("brief-{session_id}"),
                "role": "user",
                "senderRole": "parent_bot",
                "senderKind": "task_brief",
                "content": brief,
                "attachments": fresh_followup_attachments.unwrap_or_default(),
                "createdAt": at,
            }),
            &at,
            None,
        )?;

        let profile = self.profiles.read(&req.workspace_id);
        let plan_approval_policy = profile
            .as_ref()
            .map(|p| p.plan_approval_str())
            .unwrap_or("never");
        let needs_plan_approval = plan_approval_required(plan_approval_policy, req.read_only);
        let approval_id = (needs_plan_approval && !blocked).then(|| format!("plan:{plan_id}"));

        let criteria: Vec<Value> = req
            .success_criteria
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut row = json!({
                    "id": c.id.clone().unwrap_or_else(|| format!("c-{}", i + 1)),
                    "kind": c.kind,
                    "description": c.description,
                });
                if let Some(ref cmd) = c.command {
                    row["command"] = json!(cmd);
                }
                if let Some(ref p) = c.path {
                    row["path"] = json!(p);
                }
                if let Some(ref exp) = c.expect {
                    row["expect"] = json!(exp);
                }
                row
            })
            .collect();

        let execution_generation = uuid::Uuid::new_v4().to_string();
        let initial_phase = if blocked {
            "blocked"
        } else if needs_plan_approval {
            "awaiting_approval"
        } else {
            "queued"
        };
        let initial_status = if blocked {
            "paused"
        } else if needs_plan_approval {
            "awaiting_approval"
        } else {
            "accepted"
        };
        let explicit_worker = selection
            .model_selection
            .as_ref()
            .unwrap_or(&req.worker_model_selection);
        let resolved_worker = resolved_dispatch_worker_selection(
            &self.data_home,
            req.read_only,
            selection.binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer,
            profile.as_ref().and_then(|item| item.model_policy.as_ref()),
            explicit_worker,
        );
        let model_selection = canonical_model_selection_snapshot(&resolved_worker, &at);
        let declared_caps: Vec<String> = {
            let mut seen = HashSet::new();
            req.required_capabilities
                .iter()
                .map(|c| c.trim())
                .filter(|c| !c.is_empty())
                .filter(|c| seen.insert((*c).to_owned()))
                .map(str::to_owned)
                .collect()
        };
        let mut origin = json!({
            "workspaceId": req.workspace_id,
            "sessionId": session_id,
            "parentConversationId": req.parent_conversation_id,
            "anchorMessageId": req.anchor_message_ids[0],
            "anchorMessageIds": req.anchor_message_ids,
            "inputId": req.input_id,
            "surface": req.surface,
            "kind": req.kind,
            "readOnly": req.read_only,
            "resourceTags": crate::bot_bus::validate_tags(&req.resource_tags)?,
            "requiredCapabilities": req.required_capabilities,
            "capabilityAdmission": {
                "required": declared_caps,
                "inventoryHash": Value::Null,
                "inventoryKnown": true,
                "requirementsDeclared": !req.required_capabilities.is_empty(),
                "checkedAt": at,
            },
            "priority": req.priority,
            "dependsOn": req.depends_on,
            "isolation": req.isolation,
            "phase": initial_phase,
            "executionGeneration": execution_generation,
            "depth": 1,
            "parentCoordinationMaxRounds": self.parent_question_round_limit(&req.workspace_id),
            "modelSelection": model_selection,
            "initialAttemptId": uuid::Uuid::new_v4().to_string(),
        });
        if let Some((profile, revision)) = roster {
            origin["profileId"] = json!(profile);
            origin["rosterRevision"] = json!(revision);
        }
        if let Some(runtime_spec) = &req.runtime_spec {
            origin["runtimeSpec"] = json!(runtime_spec);
        }
        if req.runtime_spec.is_some()
            || profile
                .as_ref()
                .is_some_and(|p| p.runtime_binding.is_some())
        {
            origin["runtimeOverride"] = json!(selection.binding);
        }
        origin["workerRuntimeSelection"] = json!(selection);
        origin["taskAccess"] = json!(peer_protocol::TaskAccess {
            source: task_policy,
            plan_id: plan_id.clone(),
            session_id: session_id.clone(),
            follow_up_epoch: 0,
            read_only: req.read_only,
        });
        if let Some(handoff) = handoff {
            origin["directHandoff"] = json!(handoff);
        }
        if let Some(handoff) = &runtime_handoff {
            origin["contextHandoffPack"] = json!(handoff.pack);
        }
        if let Some((binding, require_verifier)) = &matter {
            binding.apply(&mut origin);
            if *require_verifier {
                origin["requireIndependentVerifier"] = true.into();
            }
        }
        if let Some(dispatch) = dispatch.as_ref() {
            if !blocked {
                origin["phase"] = json!("coordination_dispatch_pending");
            }
            origin["parentDispatch"] = json!(dispatch);
            origin["parentConversationId"] = json!(dispatch.binding.parent_conversation_id);
            if let Some(matter_id) = &dispatch.binding.matter_id {
                origin["matterId"] = json!(matter_id);
            }
        }
        let snapshot_admission = snapshot.and_then(|(id, epoch)| {
            let (gate, policy) =
                crate::memory::policy::PolicyGate::open(&self.data_home, &req.workspace_id).ok()?;
            if epoch == policy.policy_epoch && crate::memory::proposal::available(&policy) {
                origin["memorySnapshotId"] = json!(id);
                origin["governedMemorySnapshot"] = true.into();
                Some(gate)
            } else {
                None
            }
        });
        if let Some(ref predecessor) = req.supersedes {
            origin["supersedes"] = json!(predecessor);
        }
        if fresh_followup_attachments.is_some() {
            origin["startedFreshFollowUp"] = json!(true);
        }
        if let Some((count, predecessor)) = retry {
            origin["autoRetryCount"] = json!(count);
            origin["autonomousRetry"] = json!(true);
            for key in ["workerTurnsUsed", "workerTurnLimit"] {
                if let Some(value) = predecessor["delegationOrigin"].get(key) {
                    origin[key] = value.clone();
                }
            }
        }
        if let Some(ref obj_id) = req.objective_id {
            origin["objectiveId"] = json!(obj_id);
        }
        if let Some(ref aid) = approval_id {
            origin["planApprovalId"] = json!(aid);
        }

        let worker_title = matter
            .as_ref()
            .and_then(|(b, _)| b.worker_title.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
                    explicit_worker_title: Some(req.title.trim()),
                    instruction: Some(brief.trim()),
                    sibling_run_count: 1,
                    engine_label: req.runtime_spec.as_ref().map(|s| s.instance_id.as_str()),
                    ..Default::default()
                })
            });
        if origin["workerTitle"].is_null() {
            origin["workerTitle"] = json!(worker_title);
        }
        let mut plan = json!({
            "planId": plan_id,
            "conversationId": session_id,
            "originWorkspacePath": req.workspace_path,
            "targetWorkspacePath": delivery_binding["executionRoot"],
            "title": worker_title,
            "goal": brief.trim(),
            "tasks": [{
                "taskId": "task-1",
                "title": worker_title,
                "status": if blocked { "blocked" } else { "pending" },
                "evidenceRefs": [],
            }],
            "successCriteria": criteria,
            "status": initial_status,
            "workflowKind": if needs_plan_approval { "plan_approval" } else { "goal_self_driven" },
            "activation": if needs_plan_approval {
                json!({"kind": "approval_required"})
            } else {
                json!({"kind": "accepted_goal", "acceptedAt": at, "acceptedBy": "delegation"})
            },
            "deliveryBinding": delivery_binding,
            "delegationOrigin": origin,
            "executionPolicy": {
                "autonomy": if needs_plan_approval { "approval_gated" } else { "self_driven" },
                "irreversibleRequiresConfirmation": true,
                "writeScope": "workspace_and_boundaries",
            },
            "version": 1,
            "createdAt": at,
            "updatedAt": at,
            "createdBy": "project_agent",
            "criterionResults": [],
            "modelReviews": [],
            "manualConfirmations": [],
            "evidenceRefs": [],
            "progress": {"total": 1, "completed": 0, "failed": 0, "blocked": usize::from(blocked), "percent": 0},
        });
        if blocked {
            let reason = plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"].clone();
            plan["runner"] = json!({"status":"blocked","blockedReason":reason});
        }
        if let Some((binding, _)) = &matter {
            self.prepare_worker(&mut plan, binding)?;
        } else {
            let intent = if let Some(op) = op {
                if brief.trim() != brief || blocked || needs_plan_approval {
                    return Err(super::standalone::lost());
                }
                let store = checkpoint::worker_store(&self.data_home);
                Some(
                    store
                        .prepare_standalone(&req.workspace_id, &op, &plan, || {
                            self.pin_standalone_selection(&plan)
                        })
                        .map_err(|_| super::standalone::lost())?,
                )
            } else {
                None
            };
            self.write_plan(&plan)?;
            if let Some(intent) = intent {
                let snapshot = self.confirm_standalone(&plan)?;
                intent
                    .ready(
                        &checkpoint::worker_store(&self.data_home),
                        &req.workspace_id,
                        &snapshot.plan,
                        || {
                            Some((
                                snapshot.pin()?,
                                self.pin_standalone_selection(&snapshot.plan)?,
                            ))
                        },
                    )
                    .map_err(|_| super::standalone::lost())?;
            }
            if plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"] == "preparation_pending"
            {
                self.worktrees
                    .prepare_bound(&plan_id, &mut plan["deliveryBinding"], false);
                self.publish_isolation_result(&mut plan)?;
            } else if !blocked {
                self.open_plan_approval(&plan)?;
            }
        }
        drop(snapshot_admission);
        if plan["preparationAttempt"].is_u64() && plan["checkpointRun"].is_null() {
            return Ok(self.summarize(&plan));
        }
        self.finish_parent_dispatch(&mut plan)?;
        if let Some(lease) = provisional_path_lease {
            lease.commit();
        }
        if let Some(ref old_sid) = req.supersedes {
            self.release_path_lease(old_sid);
        }

        // A predecessor only leaves the current list after its successor is durable.
        // Bound predecessors are immutable. Only the activated kernel
        // successor relation may retire them in a session projection.
        if matter.is_none()
            && let Some(ref old_sid) = req.supersedes
            && let Some(mut old_plan) = self.find_plan_by_session(&req.workspace_id, old_sid)
            && fresh_followup_attachments.is_none()
            && (retry.is_some()
                || !matches!(
                    derive_session_status(&old_plan).as_str(),
                    "result_ready" | "accepted" | "verifying"
                ))
        {
            self.retire_replaced_session(&mut old_plan, &json!(session_id))?;
        }

        let all_plans = self.list_workspace_plans(&req.workspace_id);
        let _ = self.scheduler.reconcile(&req.workspace_id, &all_plans);
        if plan["delegationOrigin"]["matterId"].is_null() {
            self.emit_event(
            &req.workspace_id,
            "session_spawned",
            &session_id,
            json!({"planId": plan_id, "title": req.title, "phase": plan["delegationOrigin"]["phase"]}),
        );
        }
        if let Some(handoff) = runtime_handoff
            && plan["delegationOrigin"]["matterId"].is_null()
        {
            self.emit_event(&req.workspace_id, "runtime_handoff", &session_id, json!({
                "sourceSessionId":handoff.source_session, "sourceAttemptId":handoff.pack.source_attempt_id,
                "sourceRuntimeInstanceId":handoff.pack.source_runtime_instance_id,
                "targetRuntimeInstanceId":plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["instanceId"],
                "runId":plan_id, "attemptId":plan["delegationOrigin"]["initialAttemptId"],
            }));
        }
        Ok(self.summarize(&plan))
    }

    /// Promote eligible queued sessions according to `ExecutionScheduler`.
    pub fn promote_queued(
        &self,
        workspace_id: &str,
        holds_lease: bool,
    ) -> Result<SelectionOutcome, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        if !self.has_queued_worker(workspace_id) {
            // A running worker can still lose its reservation. Selecting from
            // an empty set would erase its original place in the durable queue.
            return Ok(SelectionOutcome {
                start: vec![],
                blocked: vec![],
            });
        }
        let matter = crate::matter::MatterService::new(&self.data_home);
        let mut sessions = self
            .workspace_presence_sessions(workspace_id)
            .map_err(crate::matter::MatterError::from)
            .map_err(crate::matter::MatterError::project_error)?;
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let mut all_plans: Vec<_> = sessions
            .iter()
            .filter(|s| matches!(s.phase.as_str(), "queued" | "running"))
            .map(|s| self.read_plan(&s.plan_id))
            .collect::<Result<_, _>>()?;
        // Dependencies, including superseded retries, are resolved against
        // the same workspace. Load terminal rows only for explicit references.
        let mut required: HashSet<String> = all_plans
            .iter()
            .flat_map(|p| {
                p["delegationOrigin"]["dependsOn"]
                    .as_array()
                    .into_iter()
                    .flatten()
            })
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect();
        let mut loaded: HashSet<String> = all_plans
            .iter()
            .filter_map(|p| p["planId"].as_str().map(str::to_owned))
            .collect();
        while !required.is_empty() {
            let mut next = HashSet::new();
            for s in sessions.iter().filter(|s| required.contains(&s.session_id)) {
                if loaded.insert(s.plan_id.clone()) {
                    let plan = self.read_plan(&s.plan_id)?;
                    if let Some(id) = plan["delegationOrigin"]["supersededBy"].as_str() {
                        next.insert(id.to_owned());
                    }
                    all_plans.push(plan);
                }
            }
            required = next;
        }
        all_plans.retain(|plan| {
            !matches!(
                plan["delegationOrigin"]["phase"].as_str(),
                Some("queued" | "running")
            ) || self.authorize_plan(plan).is_ok()
        });
        for plan in &mut all_plans {
            if plan["delegationOrigin"]["phase"] == "queued"
                && plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"]
                    == "execution_resource_waiting"
            {
                self.retry_resource_waiting_preparation(plan)?;
            }
        }
        all_plans.retain(|plan| {
            plan["delegationOrigin"]["phase"] != "queued"
                || plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"]
                    == "execution_resource_waiting"
                || matter.execution_admitted(workspace_id, plan)
        });
        let outcome = self.scheduler.select(workspace_id, &all_plans)?;
        let at = now_iso();
        let mut wins = Vec::new();
        for sid in &outcome.start {
            if let Some(candidate) = all_plans.iter().find(|plan| {
                plan["delegationOrigin"]["sessionId"] == *sid
                    && plan["delegationOrigin"]["phase"] == "queued"
            }) {
                let mut plan = self.read_plan(
                    candidate["planId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("GOAL_SOURCE_INVALID"))?,
                )?;
                if plan["delegationOrigin"]["sessionId"] != *sid
                    || plan["delegationOrigin"]["phase"] != "queued"
                    || plan["delegationOrigin"]["workspaceId"] != workspace_id
                {
                    return Err(ProjectError::code("coordination_request_stale"));
                }
                self.authorize_plan(&plan)?;
                let selected = if super::standalone::isolated(&plan) {
                    if &plan != candidate {
                        return Err(super::standalone::lost());
                    }
                    let snapshot = self.confirm_standalone(&plan)?;
                    let winner = checkpoint::worker_store(&self.data_home)
                        .select_standalone(workspace_id, &snapshot.plan, || {
                            Some((snapshot.pin()?, self.pin_standalone_selection(&plan)?))
                        })
                        .map_err(|_| super::standalone::lost())?;
                    #[cfg(test)]
                    if super::peer_opening::CUT.get() == super::peer_opening::Cut::LostSelection {
                        return Err(super::standalone::lost());
                    }
                    Some(winner)
                } else {
                    None
                };
                plan["delegationOrigin"]["phase"] = json!("running");
                plan["status"] = json!("executing");
                plan["updatedAt"] = json!(at);
                self.write_plan(&plan)?;
                if let Some(winner) = selected {
                    let published = self.confirm_standalone(&plan)?;
                    wins.push((sid.clone(), (winner, crate::sha256_json(&published.plan))));
                }
                if plan["delegationOrigin"]["matterId"].is_null() {
                    self.emit_event(
                        workspace_id,
                        "session_running",
                        sid,
                        json!({"planId": plan["planId"]}),
                    );
                }
            }
        }
        if !wins.is_empty() {
            let mut starts = self
                .scheduler
                .standalone_starts
                .try_lock()
                .map_err(|_| super::standalone::lost())?;
            if wins.iter().any(|(id, _)| starts.contains_key(id)) {
                return Err(super::standalone::lost());
            }
            starts.extend(wins);
        }
        Ok(outcome)
    }
}
