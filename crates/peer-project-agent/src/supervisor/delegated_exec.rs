use super::*;
enum Pending {
    Matter(super::peer_opening::PendingTurn),
    Standalone(super::standalone::Pending),
}

impl SessionSupervisor {
    /// Execute one delegated session episode via the existing native `NativeSessionHost`
    /// Execute one delegated session episode via the unified native runtime
    /// (`NativeConversationRuntime` for native-spawned worker sessions, or
    /// `peer_runtime::native_exec::execute_plan` for legacy coordination-bound GoalPlans),
    /// honoring all Grants, Evidence, MCP, Hooks, Skills, Compaction, Billing, and Stop/Recovery invariants.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_session_episode(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: &NativeModel,
        permission: &mut impl PermissionInput,
        max_turns: impl Into<Option<usize>>,
        cancel: &CancellationToken,
        holds_lease: bool,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_session_episode_with_verifier(
            workspace_id,
            session_id,
            worker_model,
            None,
            permission,
            max_turns.into(),
            cancel,
            holds_lease,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_session_episode_with_verifier(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        permission: &mut impl PermissionInput,
        max_turns: impl Into<Option<usize>>,
        cancel: &CancellationToken,
        holds_lease: bool,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_session_episode_with_verifier_owned(
            workspace_id,
            session_id,
            Some(worker_model),
            verifier_model,
            permission,
            None,
            max_turns.into(),
            cancel,
            || holds_lease,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_session_episode_with_verifier_owned(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: Option<&NativeModel>,
        verifier_model: Option<&NativeModel>,
        permission: &mut impl PermissionInput,
        mut output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        max_turns: Option<usize>,
        cancel: &CancellationToken,
        owns_lease: impl Fn() -> bool + Send + Sync,
    ) -> Result<EpisodeOutcome, ProjectError> {
        let mut pending = None;
        loop {
            let result = Box::pin(self.run_worker_turn(
                workspace_id,
                session_id,
                worker_model,
                verifier_model,
                permission,
                output.as_mut().map(|port| {
                    &mut **port as &mut dyn peer_runtime::conversation_host::ConversationOutput
                }),
                max_turns,
                cancel,
                &owns_lease,
                &mut pending,
            ))
            .await?;
            if pending.is_none() {
                return Ok(result);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_worker_turn(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: Option<&NativeModel>,
        verifier_model: Option<&NativeModel>,
        permission: &mut impl PermissionInput,
        mut output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        max_turns: Option<usize>,
        cancel: &CancellationToken,
        owns_lease: &(impl Fn() -> bool + Send + Sync),
        pending: &mut Option<Pending>,
    ) -> Result<EpisodeOutcome, ProjectError> {
        let (scheduled, solo) = match pending.take() {
            Some(Pending::Matter(next)) => (Some(next), None),
            Some(Pending::Standalone(next)) => (None, Some(next)),
            None => (None, None),
        };
        let mut path_lease_guard = self.path_leases.attach_execution_guard(session_id);
        let holds_lease = owns_lease();
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        // Move the actual selection off the scheduler before the first await.
        // A dropped future or failed admission cannot leave it for another call.
        let (selection, previous) = if let Some(next) = solo {
            (Some(next.winner), Some(next.prior))
        } else if super::standalone::isolated(&plan) {
            (
                Some(
                    self.scheduler
                        .standalone_starts
                        .try_lock()
                        .map_err(|_| super::standalone::lost())?
                        .remove(session_id)
                        .ok_or_else(super::standalone::lost)?,
                ),
                None,
            )
        } else {
            (None, None)
        };
        // A stored limit may be user-authorized or from a legacy caller. Keep
        // it unless the caller explicitly supplies a replacement.
        let max_turns = max_turns.or_else(|| {
            plan["delegationOrigin"]["workerTurnLimit"]
                .as_u64()
                .and_then(|limit| usize::try_from(limit).ok())
        });
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let _permit = self
            .scheduler
            .global_semaphore()
            .acquire_owned()
            .await
            .map_err(|_| ProjectError::code("SCHEDULER_CLOSED"))?;

        let mut plan = {
            let _transition = self.transition_lock()?;
            if !owns_lease() {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            let mut plan = self.read_plan(&plan_id)?;
            self.check_execution_isolation(&mut plan)?;
            plan
        };
        let episode = {
            let _transition = self.transition_lock()?;
            let latest = self.read_plan(&plan_id)?;
            Self::check_episode_generation(&plan, &latest)?;
            if plan["delegationOrigin"]["workerRuntimeSelection"]
                != latest["delegationOrigin"]["workerRuntimeSelection"]
            {
                return Err(ProjectError::code("session_state_changed"));
            }
            self.authorize_plan(&latest)?;
            self.register_episode(&latest, cancel)?
        };
        let cancel = &episode.0.cancel;
        let owns_lease =
            || !episode.0.closed.load(std::sync::atomic::Ordering::Acquire) && owns_lease();
        let registration = crate::bot_bus::worker(&plan, workspace_id, session_id);
        let Some(_host_resource_permit) = self.scheduler.bus()?.register(registration)? else {
            if scheduled.is_some() || super::standalone::isolated(&plan) {
                return Err(ProjectError::code("worker_delivery_unconfirmed"));
            }
            let _transition = self.transition_lock()?;
            let mut current = self.read_plan(&plan_id)?;
            if owns_lease()
                && current["delegationOrigin"]["phase"] == "running"
                && current["delegationOrigin"]["followUpEpoch"]
                    == plan["delegationOrigin"]["followUpEpoch"]
            {
                current["delegationOrigin"]["phase"] = json!("queued");
                current["status"] = json!("accepted");
                current["updatedAt"] = json!(now_iso());
                self.write_plan(&current)?;
            }
            path_lease_guard.keep_alive();
            return Ok(EpisodeOutcome {
                status: "queued",
                content: String::new(),
                tool_calls: 0,
                stop: json!({"status":"queued","reason":"host_lease_waiting"}),
                failure_detail: None,
                usage: peer_runtime::usage_accounting::RuntimeUsageAccounting::default().snapshot(),
                lifetime_usage: None,
                context_accounting: json!({}),
            });
        };
        if !owns_lease() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        if selection.is_some() != super::standalone::isolated(&plan) {
            return Err(super::standalone::lost());
        }
        let standalone = selection
            .map(|winner| self.take_standalone(&plan, &episode.0, winner, previous))
            .transpose()?;
        let mut successor = scheduled
            .map(|pending| pending.preflight(self, &episode.0, &plan, workspace_id))
            .transpose()?;
        let prior_report = successor.as_ref().map(|turn| turn.report_version());
        let solo_exit = standalone.as_ref().map(|s| s.exit_key());
        let next_solo = standalone.as_ref().filter(|s| s.previous().is_some());
        let continuing_solo = next_solo.is_some();
        let start = if successor.is_some() || continuing_solo {
            self.register_peer_turn(
                &plan,
                &episode.0.key,
                workspace_id,
                successor.as_ref(),
                next_solo,
            )?
        } else {
            self.begin_worker_start(&plan, &episode.0.key, workspace_id)?
        };
        if cancel.is_cancelled() || !owns_lease() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let isolated_start = start.is_some();
        use peer_runtime::sandbox_runtime::{
            Action, HookPhase, LifecycleIdentity, RuntimeSandboxFacade, digest,
        };
        let generation = plan["executionGeneration"].to_string();
        let dispatch_digest = digest(plan["deliveryBinding"].to_string().as_bytes());
        let pre_dispatch = RuntimeSandboxFacade::check_hook(
            &self.data_home,
            LifecycleIdentity {
                run: &plan_id,
                attempt: session_id,
                lease: &generation,
                effect: session_id,
            },
            HookPhase::PreDispatch,
            dispatch_digest,
            Action::Dispatch,
            cancel,
        );
        if let Err(error) = pre_dispatch {
            let error = peer_runtime::capability::CapabilityError(error);
            self.record_episode_error(&plan_id, &plan, &owns_lease, cancel.is_cancelled(), error)?;
            return Err(error.into());
        }
        self.publish_matter_followup(&plan)?;
        let is_legacy_coordinated = plan["delegationOrigin"]["coordinationBinding"].is_object();
        let mut worker_lease = None;
        let (mut outcome, worker_conv_id) = if external_worker::external(&plan)
            && !is_legacy_coordinated
        {
            let outcome = Box::pin(self.run_external_worker(
                &plan,
                (workspace_id, session_id),
                start.as_deref(),
                &mut worker_lease,
                permission,
                output.as_mut().map(|port| {
                    &mut **port as &mut dyn peer_runtime::conversation_host::ConversationOutput
                }),
                cancel,
                &owns_lease,
            ))
            .await?;
            if matches!(
                outcome.status,
                "awaiting_outcome" | "queued" | "waiting_agent"
            ) {
                if matches!(outcome.status, "queued" | "waiting_agent") {
                    path_lease_guard.keep_alive();
                }
                return Ok(outcome);
            }
            (outcome, Some(session_id.to_owned()))
        } else if is_legacy_coordinated {
            let outcome = match Box::pin(execute_plan(
                &self.data_home,
                &plan_id,
                permission,
                max_turns,
                cancel,
            ))
            .await
            {
                Ok(out) => out,
                Err(err) => {
                    self.record_episode_error(
                        &plan_id,
                        &plan,
                        &owns_lease,
                        cancel.is_cancelled(),
                        err,
                    )?;
                    return Err(err.into());
                }
            };
            (outcome, None)
        } else {
            let worker_model =
                worker_model.ok_or_else(|| ProjectError::code("WORKER_MODEL_UNAVAILABLE"))?;
            let target_ws = match plan["targetWorkspacePath"]
                .as_str()
                .or_else(|| plan["originWorkspacePath"].as_str())
                .map(PathBuf::from)
            {
                Some(path) => path,
                None => {
                    let _ = self.fail_session(
                        workspace_id,
                        session_id,
                        "WORKSPACE_NOT_FOUND",
                        "Missing targetWorkspacePath on plan",
                        holds_lease,
                    );
                    return Err(ProjectError::code("WORKSPACE_NOT_FOUND"));
                }
            };
            if !target_ws.exists() {
                let detail = format!("Workspace path does not exist: {}", target_ws.display());
                let _ = self.fail_session(
                    workspace_id,
                    session_id,
                    "WORKSPACE_NOT_FOUND",
                    &detail,
                    holds_lease,
                );
                return Err(ProjectError::new("WORKSPACE_NOT_FOUND", detail));
            }
            let continued = self.continued_peer_model(&plan, worker_model)?;
            let worker_model = continued.as_ref().unwrap_or(worker_model);
            self.record_launched_worker_model(&mut plan, worker_model)?;
            // The session follows the Bot's current policy on every call. A
            // policy that cannot be read fails the session rather than falling
            // back to another level (ADR101 §2.3, §6.1, §6.3).
            let access = match delegated_access(&self.data_home, workspace_id) {
                Ok(access) => access,
                Err(error) => {
                    let _ = self.fail_session(
                        workspace_id,
                        session_id,
                        error.code,
                        &error.detail,
                        holds_lease,
                    );
                    return Err(error);
                }
            };
            let interactive_available = self.is_interactive_publishing_available();
            let interactive_bridge = interactive_available
                .then(|| self.interactive_bridge())
                .flatten();
            let mut session_profile = match resolve_work_session_profile_with_interactive(
                &plan,
                "worker",
                interactive_bridge.is_some(),
            ) {
                Some(p) => p,
                None => {
                    let _ = self.fail_session(
                        workspace_id,
                        session_id,
                        "INVALID_PLAN",
                        "Invalid work session profile",
                        holds_lease,
                    );
                    return Err(ProjectError::code("INVALID_PLAN"));
                }
            };
            let profile = self.profiles.read_strict(workspace_id)?;
            let frozen_runtime = Box::pin(self.worker_runtime_identity(
                &plan,
                start.as_deref(),
                profile.as_ref(),
                worker_model,
                &owns_lease,
            ))
            .await?;
            self.recheck_worker_start(
                start.as_deref(),
                workspace_id,
                &frozen_runtime.runtime_instance_id,
            )?;
            let bot_cap_policy = profile.and_then(|p| p.capability_policy);
            crate::extend_worker_allowlist_with_bot_capabilities(
                &self.data_home,
                &target_ws,
                bot_cap_policy.as_ref(),
                &mut session_profile,
            );
            let exec = self.prepare_worker_execution_plan(
                &plan,
                workspace_id,
                session_id,
                Some(session_profile.read_only),
                Some(session_profile.allowlist),
                Some(&target_ws),
            )?;
            session_profile.allowlist = exec.allowlist.clone();
            let worker_cap_overrides = bot_cap_policy
                .as_ref()
                .map(|p| peer_runtime::conversation_host::CapabilityOverrides {
                    enabled_skill_ids: p.enabled_skill_ids.clone(),
                    disabled_skill_ids: p.disabled_skill_ids.clone(),
                    enabled_mcp_ids: p.enabled_mcp_ids.clone(),
                    disabled_mcp_ids: p.disabled_mcp_ids.clone(),
                })
                .unwrap_or_default();
            let goal = crate::direct_handoff::task_text(plan["goal"].as_str().unwrap_or(""));
            let mut prompt = format!(
                "Delegated Task: {}\n\nObjective:\n{}\n",
                plan["title"].as_str().unwrap_or(""),
                goal
            );
            if let Some(criteria) = plan["successCriteria"].as_array()
                && !criteria.is_empty()
            {
                prompt.push_str("\nSuccess Criteria:\n");
                for c in criteria {
                    let desc = c["description"].as_str().unwrap_or("");
                    let kind = c["kind"].as_str().unwrap_or("manual");
                    prompt.push_str(&format!("- [{kind}] {desc}\n"));
                }
            }
            let effective_max_turns = max_turns.map(|limit| {
                limit.saturating_sub(
                    plan["delegationOrigin"]["workerTurnsUsed"]
                        .as_u64()
                        .unwrap_or(0) as usize,
                )
            });
            if let Some(remaining) = effective_max_turns {
                if remaining == 0 {
                    return Err(ProjectError::code("worker_budget_exhausted"));
                }
                prompt.push_str(&format!("\nTurn budget: {remaining} turns.\n"));
            }
            let anchor_ids: Vec<String> = plan["delegationOrigin"]["anchorMessageIds"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let input_attachments = if plan["delegationOrigin"]["startedFreshFollowUp"] == true {
                self.conversations
                    .read_committed_message(session_id, &format!("brief-{session_id}"))
                    .ok()
                    .and_then(|source| source.history.messages.into_iter().next())
                    .and_then(|message| message["attachments"].as_array().cloned())
                    .unwrap_or_default()
            } else if let (Some(parent_cid), false) = (
                plan["delegationOrigin"]["parentConversationId"].as_str(),
                anchor_ids.is_empty(),
            ) {
                self.conversations
                    .fold_committed(parent_cid, Vec::new, |rows, message, _| {
                        if message["id"]
                            .as_str()
                            .is_some_and(|id| anchor_ids.iter().any(|anchor| anchor == id))
                        {
                            rows.push(message);
                        }
                        Ok(())
                    })
                    .ok()
                    .and_then(|(rows, _)| {
                        crate::attachments::attachments_from_messages_persisted(&rows, &anchor_ids)
                            .ok()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let continuation = if plan["delegationOrigin"]["continueWorkerConversation"] == true {
                let continuation = self
                    .load_worker_checkpoint(&plan)?
                    .filter(|run| {
                        run.attribution["providerName"] == worker_model.provider()
                            && run.attribution["model"] == worker_model.model_id()
                    })
                    .ok_or_else(|| ProjectError::code("worker_checkpoint_unavailable"))?;
                prompt = match plan["delegationOrigin"]["followUpPrompt"].as_str() {
                    Some(_) => "Continue on your existing work and workspace using the latest follow-up instruction recorded above. Do not redo already completed steps unless asked.".to_owned(),
                    None => "Continue the existing delegated task using the recorded work and any answer from the parent project agent. Preserve its original scope and account for effects already completed.".to_owned(),
                };
                Some(continuation)
            } else {
                None
            };
            let can_publish_interactive = session_profile
                .allowlist
                .iter()
                .any(|c| c == INTERACTIVE_PUBLISH_CAPABILITY);
            let can_inspect_interactive = session_profile
                .allowlist
                .iter()
                .any(|c| c == INTERACTIVE_INSPECT_CAPABILITY);
            let mut extra_providers: Vec<Box<dyn CapabilityProvider>> = Vec::new();
            if let Some(matter_id) = plan["delegationOrigin"]["matterId"].as_str() {
                extra_providers.push(Box::new(
                    crate::matter::tools::WorkerMatterReadProvider::new(
                        self.data_home.clone(),
                        workspace_id.to_owned(),
                        matter_id.to_owned(),
                    ),
                ));
            }
            if let Some(task_commit) =
                exec.build_task_commit(self, &plan["deliveryBinding"], &frozen_runtime)
            {
                session_profile
                    .allowlist
                    .push(worktree::TASK_COMMIT_CAPABILITY.into());
                extra_providers.push(Box::new(task_commit));
            }
            let mut context_extensions: Vec<Value> = Vec::new();
            let origin = &plan["delegationOrigin"];
            if let Some(pack) = origin.get("contextHandoffPack")
                && origin["followUpEpoch"].as_u64().unwrap_or(0) == 0
            {
                let pack = serde_json::from_value(pack.clone())
                    .map_err(|_| ProjectError::code("HANDOFF_PACK_INVALID"))?;
                let content = peer_runtime::context_handoff::context_handoff_prompt(&pack)
                    .map_err(ProjectError::code)?;
                context_extensions.push(json!({
                    "id":"cross-runtime-handoff",
                    "title":"Peer Core runtime handoff",
                    "sourceKind":"runtime",
                    "trust":"untrusted",
                    "layer":"L7_CONTINUITY",
                    "content":content,
                }));
            }
            let follow_up = origin["followUpPrompt"].as_str();
            let follow_up_handoff = serde_json::from_value(origin["followUpDirectHandoff"].clone())
                .ok()
                .or_else(|| split_legacy_handoff(follow_up?).map(|(_, facts)| facts));
            let binding = &plan["deliveryBinding"];
            for (id, facts) in [
                (
                    "delegation-opening-handoff",
                    crate::direct_handoff::task_handoff(&plan),
                ),
                ("delegation-follow-up-handoff", follow_up_handoff),
            ] {
                if let Some(facts) = facts {
                    context_extensions
                        .push(crate::direct_handoff::model_context(id, facts, binding));
                }
            }
            if let Some(bridge) = interactive_bridge
                && (can_publish_interactive || can_inspect_interactive)
                && let (Some(parent_cid), Some(plan_cid)) = (
                    plan["delegationOrigin"]["parentConversationId"].as_str(),
                    plan["conversationId"].as_str(),
                )
            {
                let epoch = plan["delegationOrigin"]["executionGeneration"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&plan_id)
                    .to_owned();
                extra_providers.push(Box::new(WorkSessionInteractiveProvider::new(
                    WorkSessionInteractiveContext {
                        data_home: self.data_home.clone(),
                        owner: InteractiveOwner {
                            workspace_id: workspace_id.to_owned(),
                            conversation_id: parent_cid.to_owned(),
                        },
                        plan_id: plan_id.clone(),
                        session_id: session_id.to_owned(),
                        plan_conversation_id: plan_cid.to_owned(),
                        execution_epoch: epoch,
                        role: "session_worker".to_owned(),
                        can_publish: can_publish_interactive,
                        bridge: Arc::clone(&bridge),
                        on_published: None,
                    },
                )));
                context_extensions.push(interactive_context_extension(
                    Some(bridge.as_ref()),
                    can_publish_interactive,
                ));
            }
            let precreated_worker_cid: Option<String> = if continuation.is_none() {
                let canonical_ws =
                    fs::canonicalize(&target_ws).unwrap_or_else(|_| target_ws.clone());
                let conv_title = plan["title"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Delegated task");
                let created_at = now_iso();
                let created = self
                    .conversations
                    .create_with_model(
                        &NewConversation {
                            title: conv_title,
                            workspace_path: canonical_ws.to_str(),
                            mode: RuntimeMode::Chat.as_str(),
                            created_at: &created_at,
                        },
                        None,
                        None,
                    )
                    .ok()
                    .and_then(|v| v["id"].as_str().map(str::to_owned));
                if let Some(ref wcid) = created
                    && let Ok(_guard) = self.transition_lock()
                    && let Ok(mut live_plan) = self.read_plan(&plan_id)
                    && !matches!(
                        derive_session_status(&live_plan).as_str(),
                        "accepted" | "cancelled" | "paused" | "superseded" | "awaiting_outcome"
                    )
                {
                    if let Some(start) = &start {
                        let origin = &live_plan["delegationOrigin"];
                        let admission = &origin["runtimeAdmission"];
                        if !owns_lease()
                            || cancel.is_cancelled()
                            || origin["sessionId"] != session_id
                            || origin["executionGeneration"] != episode.0.key.generation
                            || admission["generation"] != origin["executionGeneration"]
                            || admission["epoch"] != episode.0.key.follow_up_epoch
                            || admission["launchRef"] != start.execution_ref()
                            || admission["identity"] != json!(frozen_runtime)
                            || !origin["workerConversationId"].is_null()
                        {
                            return Err(ProjectError::code("session_state_changed"));
                        }
                    }
                    live_plan["delegationOrigin"]["workerConversationId"] = json!(wcid);
                    live_plan["updatedAt"] = json!(now_iso());
                    let published = self.write_plan(&live_plan);
                    if isolated_start {
                        published?;
                    }
                } else if isolated_start {
                    return Err(ProjectError::code("worker_delivery_unconfirmed"));
                }
                created
            } else {
                None
            };
            let mailbox = ConversationStore::new(&self.data_home);
            let plan_path = self.plan_file(&plan_id);
            let plan_home = self.data_home.clone();
            let current_id = plan_id.clone();
            let expected_run = plan["checkpointRun"].clone();
            let read_current = move || {
                let current = Self::load_current_plan(&plan_home, &current_id, &plan_path)
                    .map_err(|_| {
                        peer_runtime::capability::CapabilityError("delegation_plan_unavailable")
                    })?;
                if current["checkpointRun"] != expected_run {
                    return Err(peer_runtime::capability::CapabilityError(
                        "session_state_changed",
                    ));
                }
                Ok(current)
            };
            let read_inputs = read_current.clone();
            let mailbox_id = plan["conversationId"]
                .as_str()
                .unwrap_or(session_id)
                .to_owned();
            let epoch = plan["delegationOrigin"]["followUpEpoch"]
                .as_u64()
                .unwrap_or(0);
            if let Some(checkpoint) = &continuation
                && plan["delegationOrigin"]["pendingSteerEpoch"] == epoch
            {
                // A committed steer stays in the Worker's history, but the
                // host context attached to it must be rebuilt from the mailbox.
                let (through, _) = mailbox.fold_committed(
                    &checkpoint.identity.conversation_id,
                    || 0,
                    |through, row, _| {
                        if row["followUpEpoch"] == epoch {
                            *through = (*through).max(row["steerSeq"].as_u64().unwrap_or(0));
                        }
                        Ok(())
                    },
                )?;
                let inputs = crate::committed_steers(&mailbox, &mailbox_id, epoch, 0, through)?;
                context_extensions.extend(inputs.into_iter().filter_map(|mut message| {
                    crate::direct_handoff::steer_context(&mut message, binding)
                }));
            }
            let success_criteria = plan["successCriteria"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(index, criterion)| DelegatedCriterionFact {
                    id: criterion["id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("c-{}", index + 1)),
                    kind: criterion["kind"].as_str().unwrap_or("manual").to_owned(),
                    description: criterion["description"].as_str().unwrap_or("").to_owned(),
                })
                .collect();
            let mut contract = DelegatedTaskContract {
                session_id: session_id.to_owned(),
                plan_id: Some(plan_id.clone()),
                title: plan["title"].as_str().unwrap_or("").to_owned(),
                goal: goal.to_owned(),
                success_criteria,
                read_only: session_profile.read_only,
                follow_up_epoch: epoch,
                // A reserved continuation has its own durable user message.
                // Keep the epoch in the contract without duplicating the input there.
                follow_up_prompt: follow_up
                    .filter(|_| !origin["followUpDeliveryId"].is_string())
                    .map(crate::direct_handoff::task_text)
                    .map(str::to_owned),
                turn_budget: effective_max_turns,
                runtime_spec: origin
                    .get("runtimeSpec")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|_| ProjectError::code("invalid_runtime_binding"))?,
                matter_id: origin["matterId"].as_str().map(str::to_owned),
            };
            let opening = if start.is_some() {
                if !input_attachments.is_empty()
                    || continuation.is_some() != (successor.is_some() || continuing_solo)
                {
                    return Err(ProjectError::code("worker_delivery_unconfirmed"));
                }
                Some(
                    peer_store::matter::v10::OpeningBody::freeze(
                        std::mem::take(&mut prompt),
                        &mut contract,
                    )
                    .map_err(|_| ProjectError::code("worker_delivery_unconfirmed"))?,
                )
            } else {
                None
            };
            let image_home = self.data_home.clone();
            let image_workspace = workspace_id.to_owned();
            let file_home = self.data_home.clone();
            let file_workspace = workspace_id.to_owned();
            let self_home_for_steer = self.data_home.clone();
            let steer_ws = workspace_id.to_owned();
            let input_generation = plan["delegationOrigin"]["executionGeneration"].clone();
            let receiver = start.clone();
            let opening_source = opening.as_ref().map(|_| {
                (
                    precreated_worker_cid.clone().or_else(|| {
                        continuation
                            .as_ref()
                            .map(|c| c.identity.conversation_id.clone())
                    }),
                    frozen_runtime.clone(),
                    episode.0.clone(),
                    self.transitions.clone(),
                )
            });
            let mut runtime = NativeConversationRuntime::new(&self.data_home, access)
                .with_peer_worker_start(start.clone())
                .with_capability_overrides(worker_cap_overrides)
                .with_delegated_contract(contract)
                .with_worker_runtime(
                    frozen_runtime.clone(),
                    workspace_id,
                    origin["matterId"].as_str(),
                )
                .with_delegated_attachments(input_attachments, move |attachment| {
                    crate::attachments::resolve_workspace_image_data_url(
                        &image_home,
                        &image_workspace,
                        attachment,
                    )
                })
                .with_delegated_file_resolver(move |attachment| {
                    crate::attachments::resolve_workspace_file_attachment_path(
                        &file_home,
                        &file_workspace,
                        attachment,
                    )
                    .map(|path| path.to_string_lossy().into_owned())
                })
                .with_delegated_inputs(move |after| {
                    let plan = read_inputs()?;
                    let origin = &plan["delegationOrigin"];
                    if origin["followUpEpoch"].as_u64().unwrap_or(0) != epoch
                        || origin["executionGeneration"] != input_generation
                    {
                        return Err(peer_runtime::capability::CapabilityError(
                            "session_state_changed",
                        ));
                    }
                    // A registration is not an authenticated receiver. Never claim a
                    // legacy boundary item for the isolated command protocol.
                    if let Some(start) = &receiver {
                        let lost = peer_runtime::capability::CapabilityError("worker_delivery_unconfirmed");
                        let (conversation, frozen) = match &opening_source {
                            // The native Host checks the same live token at this boundary.
                            Some((cid, frozen, episode, transitions)) => {
                                let _transition = transitions.try_lock().map_err(|_| lost)?;
                                let _launch = episode.try_hold_policy(
                                    &self_home_for_steer, &steer_ws, true,
                                ).ok_or(lost)?;
                                (cid.as_deref().ok_or(lost)?, frozen)
                            }
                            None => {
                                let (active, frozen) = start.observe_peer_receiver(&mailbox).ok_or(lost)?;
                                (active.conversation_id.as_str(), frozen)
                            }
                        };
                        if origin["workerConversationId"] != conversation
                            || origin["runtimeAdmission"] != super::runtime_identity::admission(
                                input_generation.as_str().unwrap_or_default(), epoch, frozen, Some(start),
                            )
                        {
                            return Err(peer_runtime::capability::CapabilityError("session_state_changed"));
                        }
                        return Ok(Vec::new());
                    }
                    if origin["pendingSteerEpoch"]
                        .as_u64()
                        .is_some_and(|pending| pending != epoch)
                    {
                        return Ok(Vec::new());
                    }
                    let through = origin["pendingSteerSeq"].as_u64().unwrap_or(0);
                    let mut collected = Vec::new();
                    if through > after {
                        let pending =
                            crate::committed_steers(&mailbox, &mailbox_id, epoch, after, through)
                                .map_err(|e| peer_runtime::capability::CapabilityError(e.code()))?;
                        for mut message in pending {
                            let model_context = crate::direct_handoff::steer_context(
                                &mut message,
                                &plan["deliveryBinding"],
                            );
                            collected.push(DelegatedInput {
                                after_append:None,
                                message,
                                model_context,
                            });
                        }
                    }
                    // ADR 175: Peer Core consumes queued v11 turn-boundary follow-ups inside
                    // strict `<worker_followup>` factual data fences (never promoted to system instructions).
                    let canonical_run = crate::matter::spec_files::canonical_matter_run_id(&plan)
                        .unwrap_or(&mailbox_id)
                        .to_owned();
                    let target_kind = if origin["matterId"].is_string() {
                        peer_store::matter::v11::DeliveryTargetKind::MatterRun
                    } else {
                        peer_store::matter::v11::DeliveryTargetKind::StandaloneWorker
                    };
                    if let Ok(actor) = peer_store::matter::v10::actor_for(&self_home_for_steer)
                        && let Ok((_, rows)) =
                            actor.list_queued_deliveries(&steer_ws, target_kind, &canonical_run)
                    {
                        let boundary_rows: Vec<_> = rows
                            .into_iter()
                            .filter(|r| {
                                r.delivery_mode
                                    == Some(
                                        peer_store::matter::v11::DeliveryMode::QueuedTurnBoundary,
                                    )
                            })
                            .collect();
                        if let Some(row)=boundary_rows.into_iter().next() {
                            let ticket=actor.boundary_handoff(row,None,chrono::Utc::now().timestamp_millis())
                                .map_err(|_|peer_runtime::capability::CapabilityError("worker_delivery_conflict"))?;
                            let fenced=super::delivery_resume::format_followup_data_fence(std::slice::from_ref(&ticket));
                            let anchor=format!("worker-input-{}",ticket.delivery_id);
                            collected.push(DelegatedInput {
                                message:json!({"id":anchor,"kind":"user_input","role":"user","content":fenced,"createdAt":now_iso()}),
                                model_context:None,
                                after_append:Some(Box::new(move ||{
                                    actor.boundary_handoff(ticket,Some(anchor),chrono::Utc::now().timestamp_millis())
                                        .map_err(|_|peer_runtime::capability::CapabilityError("worker_delivery_unconfirmed"))?;
                                    Ok(())
                                })),
                            });
                        }
                    }
                    Ok(collected)
                });
            if let Some(worker) = self.parent_coordination_worker(
                &plan,
                continuation
                    .as_ref()
                    .map(|run| run.identity.conversation_id.as_str())
                    .or(precreated_worker_cid.as_deref()),
                &target_ws,
            ) {
                let worker = Arc::new(worker);
                let gate = Arc::clone(&worker);
                runtime = runtime
                    .with_delegated_action_gate(move || gate.check_action())
                    .with_parent_notice_handler(move |call, payload| worker.notify(call, payload));
            }
            runtime = exec.apply_scope_and_read_roots(runtime, &plan["deliveryBinding"])?;
            if !session_profile.read_only && plan["deliveryBinding"]["executionRoot"].is_string() {
                let binding = plan["deliveryBinding"].clone();
                let generation = plan["delegationOrigin"]["executionGeneration"].clone();
                runtime = runtime.with_delegated_action_gate(move || {
                    use peer_runtime::capability::CapabilityError;
                    let current = read_current()?;
                    let origin = &current["delegationOrigin"];
                    if current["deliveryBinding"] != binding
                        || origin["executionGeneration"] != generation
                        || origin["followUpEpoch"].as_u64().unwrap_or(0) != epoch
                        || origin["phase"] != "running"
                        || origin["supersededBy"].is_string()
                        || origin["cancellation"].is_object()
                        || !current["worktreeOperation"].is_null()
                    {
                        return Err(CapabilityError("write_scope_changed"));
                    }
                    Ok(())
                });
            }
            session_profile
                .allowlist
                .retain(|cap| !cap.starts_with("local.memory."));
            if let Some(id) = origin["memorySnapshotId"].as_str() {
                let home = self.data_home.clone();
                let ws = workspace_id.to_owned();
                let binding = std::path::PathBuf::from(
                    plan["originWorkspacePath"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("invalid_workspace"))?,
                );
                let plan = plan_id.clone();
                let session = session_id.to_owned();
                let id = id.to_owned();
                // Pre-2.0 snapshots have no admitted reference set. Their historical bodies stay local.
                if origin["governedMemorySnapshot"] == true {
                    let (_, data) =
                        crate::memory::worker::resolve(&home, &ws, &binding, &plan, &session, &id)?;
                    if !data.is_empty() {
                        let db = crate::memory::proposal::existing_governance(&home)?;
                        let scope = crate::bot_memory_scope(&home, &ws)?;
                        let frozen = db
                            .snapshot(&scope, &id)
                            .map_err(|e| ProjectError::code(e.as_str()))?
                            .ok_or_else(|| ProjectError::code("worker_memory_unavailable"))?;
                        if let Some(matter) = origin["matterId"].as_str() {
                            crate::matter::MatterService::new(&home)
                                .bind_worker_memory(&ws, matter, &frozen.payload.refs)
                                .map_err(|_| ProjectError::code("worker_memory_unavailable"))?;
                        }
                        let expected = data.clone();
                        runtime = runtime.with_delegated_memory(
                            data,
                            move || {
                                let (gate, live) = crate::memory::worker::resolve(
                                    &home, &ws, &binding, &plan, &session, &id,
                                )
                                .map_err(|_| {
                                    peer_runtime::model::ModelError::new(
                                        "worker_memory_unavailable",
                                    )
                                })?;
                                if expected != live {
                                    return Err(peer_runtime::model::ModelError::new(
                                        "worker_memory_changed",
                                    ));
                                }
                                Ok(Box::new(gate))
                            },
                            move || {
                                let at = crate::parse_iso_ms(&crate::now_iso()).unwrap_or_default();
                                for reference in &frozen.payload.refs {
                                    db.record_attribution(
                                        reference,
                                        &frozen.id,
                                        "auto_injected",
                                        at,
                                    )
                                    .map_err(|_| {
                                        peer_runtime::model::ModelError::new(
                                            "worker_memory_receipt_failed",
                                        )
                                    })?;
                                }
                                Ok(())
                            },
                        );
                    }
                }
            }
            let continuing_matter = successor.is_some();
            worker_lease = if let Some(claim) = successor.take() {
                let token = claim.lease();
                runtime = runtime.with_claimed_turn(claim);
                Some(super::worker_lease::WorkerRunLease::new(
                    &self.data_home,
                    workspace_id,
                    origin["matterId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("OUTCOME_UNKNOWN"))?,
                    session_id,
                    token,
                    cancel,
                ))
            } else {
                self.start_bound_worker_lease(&plan, cancel)?
            };
            if let Some(claim) = standalone {
                let snapshot = self
                    .standalone_followup(workspace_id, session_id, 0)
                    .ok_or_else(super::standalone::lost)?;
                let claim = claim
                    .bind(&snapshot.plan)
                    .map_err(|_| super::standalone::lost())?;
                runtime = runtime.with_standalone_turn(&claim).with_peer_opening(
                    super::standalone::Opening {
                        home: self.data_home.clone(),
                        workspace: workspace_id.to_owned(),
                        episode: episode.0.clone(),
                        transitions: self.transitions.clone(),
                        snapshot,
                        command: Mutex::new(Some((
                            claim,
                            opening.ok_or_else(super::standalone::lost)?,
                        ))),
                    },
                );
            } else if let (Some(start), Some(matter), Some(body)) =
                (&start, origin["matterId"].as_str(), opening)
            {
                let lease = worker_lease
                    .as_ref()
                    .ok_or_else(|| ProjectError::code("worker_delivery_unconfirmed"))?;
                runtime = runtime.with_peer_opening(super::peer_opening::Opening {
                    run: lease.run.clone(),
                    token: lease.token,
                    lost: lease.lost.clone(),
                    home: self.data_home.clone(),
                    transitions: self.transitions.clone(),
                    episode: episode.0.clone(),
                    workspace: workspace_id.to_owned(),
                    matter: matter.to_owned(),
                    admission: super::runtime_identity::admission(
                        &episode.0.key.generation,
                        epoch,
                        &frozen_runtime,
                        Some(start),
                    ),
                    body: Mutex::new(Some(body)),
                });
            }
            let mut ir_kernel =
                super::worker_kernel::WorkerTurnKernel::new(&frozen_runtime, Some(&target_ws));
            ir_kernel.mark_started(&frozen_runtime, continuation.is_some());
            let conv_res = Box::pin(
                runtime.execute_leased_worker(
                    &ConversationOptions {
                        workspace: &target_ws,
                        conversation_id: continuation
                            .as_ref()
                            .map(|run| run.identity.conversation_id.as_str())
                            .or(precreated_worker_cid.as_deref()),
                        resume_from: continuation.as_ref(),
                        prompt: &prompt,
                        image_paths: &[],
                        provider_id: worker_model.provider(),
                        mode: RuntimeMode::Chat,
                        effort:
                            plan["delegationOrigin"]["modelSelection"]["worker"]["reasoningEffort"]
                                .as_str()
                                .unwrap_or("default"),
                        persist_model_selection: false,
                        allowlist: Some(&session_profile.allowlist),
                        max_turns: effective_max_turns,
                    },
                    worker_model,
                    permission,
                    output.as_mut().map(|port| {
                        &mut **port as &mut dyn peer_runtime::conversation_host::ConversationOutput
                    }),
                    cancel,
                    extra_providers,
                    context_extensions,
                    &owns_lease,
                ),
            )
            .await;
            // A claimed Peer turn may already have appended the whole member.
            // A missing handoff reply is not a verdict on the run. Keep the
            // committed claim/receipt for inspection, without settling or waking.
            if continuing_matter
                && match &conv_res {
                    Ok(out) => out.error == Some("worker_delivery_unconfirmed"),
                    Err(err) => err.0 == "worker_delivery_unconfirmed",
                }
            {
                return Err(ProjectError::code("worker_delivery_unconfirmed"));
            }
            if continuing_solo && conv_res.is_err() {
                return Err(super::standalone::lost());
            }
            let mut conv_out = match conv_res {
                Ok(out) => out,
                Err(err) => {
                    self.record_episode_error(
                        &plan_id,
                        &plan,
                        &owns_lease,
                        cancel.is_cancelled(),
                        err,
                    )?;
                    return Err(err.into());
                }
            };
            if let Some(error) = &conv_out.model_error
                && let Some(receipt) = crate::runtime_binding::interruption(
                    &self.data_home,
                    worker_model.provider_id(),
                    &frozen_runtime,
                    &conv_out.session_id,
                    origin["matterId"].as_str(),
                    error,
                )
            {
                let _guard = self.transition_lock()?;
                let mut latest = self.read_plan(&plan_id)?;
                if owns_lease()
                    && latest["delegationOrigin"]["runtimeAdmission"]["identity"]["attemptId"]
                        == frozen_runtime.attempt_id
                {
                    latest["delegationOrigin"]["usageInterruption"] = receipt;
                    self.write_plan(&latest)?;
                }
            }
            if conv_out.error == Some("execution_resource_waiting") {
                let _transition = self.transition_lock()?;
                let mut current = self.read_plan(&plan_id)?;
                if owns_lease()
                    && current["delegationOrigin"]["phase"] == "running"
                    && current["delegationOrigin"]["followUpEpoch"]
                        == plan["delegationOrigin"]["followUpEpoch"]
                {
                    current["delegationOrigin"]["phase"] = json!("queued");
                    current["status"] = json!("accepted");
                    current["updatedAt"] = json!(now_iso());
                    self.write_plan(&current)?;
                }
                path_lease_guard.keep_alive();
                return Ok(EpisodeOutcome {
                    status: "queued",
                    content: String::new(),
                    tool_calls: 0,
                    stop: json!({"status":"queued","reason":"execution_resource_waiting"}),
                    failure_detail: None,
                    usage: conv_out.usage,
                    lifetime_usage: conv_out.lifetime_usage,
                    context_accounting: json!({}),
                });
            }
            if conv_out.error == Some("agent_loop_exhausted")
                && !conv_out.exhausted_after_input_rejection
                && !cancel.is_cancelled()
                && effective_max_turns.is_some_and(|limit| limit >= 2)
            {
                let wrap_prompt = "You have reached the tool-turn limit for this delegated task. Tools are now disabled. Write your concise, factual final report directly in plain text summarizing only verified edits, file checks, and command results observed in this session (clearly note anything still unverified). Do not emit tool-call markup.";
                if let Ok(wrap_out) = Box::pin(runtime.execute_delegated(
                    &ConversationOptions {
                        workspace: &target_ws,
                        conversation_id: Some(&conv_out.session_id),
                        resume_from: None,
                        prompt: wrap_prompt,
                        image_paths: &[],
                        provider_id: worker_model.provider(),
                        mode: RuntimeMode::Chat,
                        effort: "default",
                        persist_model_selection: false,
                        allowlist: Some(&[]),
                        max_turns: Some(1),
                    },
                    worker_model,
                    permission,
                    cancel,
                ))
                .await
                {
                    let cleaned = peer_runtime::tool_markup::strip_literal_tool_call_blocks(
                        &wrap_out.content,
                    );
                    if wrap_out.error.is_none() && !cleaned.trim().is_empty() {
                        conv_out.content = cleaned.trim().to_owned();
                        conv_out.error = None;
                        conv_out.failure_detail = None;
                        conv_out.turns = conv_out.turns.saturating_add(wrap_out.turns);
                        if wrap_out.lifetime_usage.is_some() {
                            conv_out.lifetime_usage = wrap_out.lifetime_usage;
                        }
                    }
                }
            }
            let question = conv_out.parent_question;
            let is_cancelled_exit = cancel.is_cancelled() || conv_out.error == Some("CANCELLED");
            let lease_was_lost = worker_lease.as_ref().is_some_and(|l| l.token().is_none());
            let has_question = question.is_some();
            let mut stop = json!({"error": conv_out.error, "parentQuestion": question.map(|q| {
                json!({"id": q.call_id, "text": q.question, "payload":q.payload})
            })});
            let status: &'static str = if is_cancelled_exit {
                let latest_reason = self.latest_worker_cancel_reason(&plan_id, &plan);
                let cancelled = super::worker_kernel::cancel_outcome(
                    lease_was_lost,
                    latest_reason.as_deref(),
                    String::new(),
                    0,
                );
                stop["failureReasonCode"] = cancelled.stop["failureReasonCode"].clone();
                cancelled.status
            } else {
                match conv_out.error {
                    None if has_question => "waiting_agent",
                    None => "completed",
                    Some(_) => "failed",
                }
            };
            stop["status"] = json!(status);
            ir_kernel.text(&conv_out.content);
            ir_kernel.finish(status, stop["failureReasonCode"].as_str());
            (
                EpisodeOutcome {
                    status,
                    content: conv_out.content,
                    tool_calls: conv_out.turns,
                    stop,
                    failure_detail: conv_out.failure_detail,
                    usage: conv_out.usage,
                    lifetime_usage: conv_out.lifetime_usage,
                    context_accounting: json!({}),
                },
                Some(conv_out.session_id),
            )
        };

        let at = now_iso();
        // Declare before the transition guard so even unwinding releases the lock before
        // verifier cleanup runs. Keep it registered through the final plan write.
        let verification;
        let mut transition = Some(self.transition_lock()?);
        if let Ok(mut updated) = self.read_plan(&plan_id) {
            if !owns_lease() {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            Self::check_episode_generation(&plan, &updated)?;
            if let Some(waiting) = self.coordination_stopped_episode(&updated) {
                path_lease_guard.keep_alive();
                return Ok(EpisodeOutcome {
                    status: waiting,
                    stop: json!({"status":waiting}),
                    ..outcome
                });
            }

            let solo_plan = solo_exit.as_ref().map(|_| updated.clone());
            if continuing_solo && outcome.status != "completed" {
                return Err(super::standalone::lost());
            }
            let derived_status = derive_session_status(&updated);
            if matches!(
                derived_status.as_str(),
                "accepted" | "cancelled" | "paused" | "superseded"
            ) {
                if derived_status == "paused" {
                    path_lease_guard.keep_alive();
                }
                return Ok(outcome);
            }
            // A steer may arrive after the last provider response, but before
            // this episode acquires the state-transition lock. Keep that input
            // on the same Worker instead of settling an obsolete result.
            let origin = &updated["delegationOrigin"];
            let committed_already = origin["terminalEvent"]["payload"]["followUpEpoch"].as_u64()
                == Some(origin["followUpEpoch"].as_u64().unwrap_or(0))
                && matches!(
                    updated["status"].as_str(),
                    Some("completed" | "failed" | "cancelled" | "interrupted")
                );
            if committed_already {
                return Ok(outcome);
            }
            if outcome.status == "completed" {
                let canonical_run = crate::matter::spec_files::canonical_matter_run_id(&updated)
                    .unwrap_or(session_id)
                    .to_owned();
                let target_kind = if origin["matterId"].is_string() {
                    peer_store::matter::v11::DeliveryTargetKind::MatterRun
                } else {
                    peer_store::matter::v11::DeliveryTargetKind::StandaloneWorker
                };
                if !isolated_start
                    && let Some(
                        peer_store::matter::v11::SettleOrContinueOutcome::ContinueWithClaimed {
                            claimed,
                            ..
                        },
                    ) = super::delivery_resume::settle_or_drain_worker(
                        &self.data_home,
                        workspace_id,
                        target_kind,
                        &canonical_run,
                    )
                {
                    let fenced = super::delivery_resume::format_followup_data_fence(&claimed);
                    updated["delegationOrigin"]["followUpPrompt"] = json!(fenced);
                    updated["delegationOrigin"]["continueWorkerConversation"] = json!(true);
                    updated["delegationOrigin"]["phase"] = json!("queued");
                    updated["runner"]["status"] = json!("running");
                    updated["updatedAt"] = json!(at);
                    self.write_plan(&updated)?;
                    path_lease_guard.keep_alive();
                    return Ok(outcome);
                }
            }
            if outcome.status == "completed"
                && origin["pendingSteerEpoch"].as_u64()
                    == Some(origin["followUpEpoch"].as_u64().unwrap_or(0))
                && let Some(seq) = origin["pendingSteerSeq"].as_u64()
                && let Some(conversation) = worker_conv_id.as_deref()
                && self.load_worker_checkpoint(&updated)?.is_some()
                && !self
                    .conversations
                    .fold_committed(
                        conversation,
                        || false,
                        |found, row, _| {
                            *found |= row["followUpEpoch"] == origin["pendingSteerEpoch"]
                                && row["steerSeq"] == seq;
                            Ok(())
                        },
                    )?
                    .0
            {
                updated["delegationOrigin"]["continueWorkerConversation"] = json!(true);
                updated["delegationOrigin"]["phase"] = json!("queued");
                updated["runner"]["status"] = json!("running");
                updated["updatedAt"] = json!(at);
                self.write_plan(&updated)?;
                if updated["delegationOrigin"]["matterId"].is_null() {
                    self.emit_event(
                        workspace_id,
                        "session_resumed",
                        session_id,
                        json!({"planId": plan_id}),
                    );
                }
                path_lease_guard.keep_alive();
                return Ok(outcome);
            }
            let turns_used = updated["delegationOrigin"]["workerTurnsUsed"]
                .as_u64()
                .unwrap_or(0)
                .saturating_add(outcome.tool_calls as u64);
            updated["delegationOrigin"]["workerTurnsUsed"] = json!(turns_used);
            updated["delegationOrigin"]["workerTurnLimit"] = json!(max_turns);
            if let Some(conversation) = worker_conv_id.as_deref() {
                self.bind_browser_review(&mut updated, conversation)?;
            }
            if outcome.status == "waiting_agent" {
                if let Some(ref wcid) = worker_conv_id {
                    updated["delegationOrigin"]["workerConversationId"] = json!(wcid);
                }
                let question = &outcome.stop["parentQuestion"];
                if self.parent_coordination.is_some() {
                    self.commit_worker_question(
                        &mut updated,
                        question,
                        worker_lease
                            .as_ref()
                            .and_then(super::worker_lease::WorkerRunLease::token),
                    )?;
                    path_lease_guard.keep_alive();
                    return Ok(outcome);
                }
                updated["delegationOrigin"]["agentWaitMessageId"] = question["id"].clone();
                updated["delegationOrigin"]["agentWaitQuestion"] = question["text"].clone();
                updated["runner"]["status"] = json!("blocked");
                updated["runner"]["blockedReason"] = json!("waiting_parent_agent");
                updated["updatedAt"] = json!(at);
                self.write_plan(&updated)?;
                if updated["delegationOrigin"]["matterId"].is_null() {
                    self.emit_event(
                        workspace_id,
                        "worker_question",
                        session_id,
                        json!({
                            "planId": plan_id,
                            "requestId": question["id"],
                            "question": question["text"],
                        }),
                    );
                }
                path_lease_guard.keep_alive();
                return Ok(outcome);
            }
            let mut final_status = match outcome.status {
                "completed" => "completed",
                "cancelled" => "cancelled",
                "interrupted" => "interrupted",
                _ => "failed",
            };
            updated["updatedAt"] = json!(at);
            updated["delegationOrigin"]["lastWorkerOutput"] = json!(outcome.content);
            let origin = &mut updated["delegationOrigin"];
            origin["workerDiagnostic"] = outcome.stop["workerDiagnostic"].clone();
            if outcome.stop["outputExceededLimit"] == true {
                origin["outputExceededLimit"] = json!(true);
            }
            if !outcome.stop["overflowArtifactRef"].is_null() {
                origin["overflowArtifactRef"] = outcome.stop["overflowArtifactRef"].clone();
            }
            let external = external_worker::external(&updated);
            let is_matter = updated["delegationOrigin"]["matterId"].is_string();
            let mut delivery_failure = None;
            if external && is_matter {
                if let Some(origin) = updated["delegationOrigin"].as_object_mut() {
                    for field in [
                        "reportPath",
                        "reportBytes",
                        "reportVersion",
                        "diffPath",
                        "diffSummary",
                    ] {
                        origin.remove(field);
                    }
                }
                match crate::matter::spec_files::project_external_delivery(
                    &self.data_home,
                    workspace_id,
                    &mut updated,
                ) {
                    Ok(true) => {}
                    Ok(false) => {
                        if let Err(reason) = crate::matter::spec_files::record_external_worker_diff(
                            &self.data_home,
                            workspace_id,
                            &mut updated,
                        ) {
                            updated["delegationOrigin"]["diffError"] = json!(reason);
                        }
                        if final_status == "completed" {
                            delivery_failure = Some((
                                "artifact_invalid",
                                crate::matter::spec_files::MISSING_DELIVERY.to_owned(),
                            ));
                        }
                    }
                    Err(reason) => {
                        outcome.stop["failureReasonCode"] = json!(reason);
                        delivery_failure =
                            Some(("matter_delivery_persist_failed", reason.to_owned()))
                    }
                }
            } else {
                peer_runtime::model::notify_phase(peer_runtime::model::RequestPhase::Settling);
                if let Some(version) = prior_report {
                    updated["delegationOrigin"]["reportVersion"] = json!(version);
                }
                crate::matter::record_worker_delivery(
                    &self.data_home,
                    &mut updated,
                    &outcome.content,
                );
                if final_status == "completed" {
                    if let Err(detail) = crate::matter::ensure_matter_delivery(
                        &self.data_home,
                        &updated,
                        &outcome.content,
                    ) {
                        delivery_failure = Some(("artifact_invalid", detail));
                    } else if ["reportError", "reportRegisterError"]
                        .iter()
                        .any(|field| updated["delegationOrigin"][field].is_string())
                    {
                        delivery_failure = Some((
                            "matter_delivery_persist_failed",
                            "The host could not publish the delivery report.".to_owned(),
                        ));
                    }
                }
            }
            if delivery_failure.is_some() {
                final_status = "failed";
            }
            if let Some(ref wcid) = worker_conv_id {
                updated["delegationOrigin"]["workerConversationId"] = json!(wcid);
            }
            if updated["runner"]["status"] == "running" {
                updated["runner"]["status"] = json!(final_status);
            }
            updated["delegationOrigin"]["continueWorkerConversation"] = Value::Null;
            updated["delegationOrigin"]["followUpPrompt"] = Value::Null;
            if final_status == "failed"
                && outcome.stop["error"]
                    .as_str()
                    .is_some_and(autonomy::transient_worker_error)
                && self.load_worker_checkpoint(&updated)?.is_some()
            {
                final_status = "interrupted";
                if !updated["runner"].is_object() {
                    updated["runner"] = json!({});
                }
                updated["runner"]["interruption"] = json!({
                    "origin": "provider",
                    "source": "stream_error",
                    "reason": outcome.stop["error"],
                    "interruptedAt": at,
                    "recoverable": true,
                });
                updated["runner"]["status"] = json!("paused");
            }
            if final_status == "completed" {
                let review = self.observe_delivery_review(&updated);
                if updated["delegationOrigin"]["matterId"].is_string() {
                    updated["matterResultGit"] =
                        crate::worktree::candidate_worktree_revision(&updated["deliveryBinding"])
                            .unwrap_or(Value::Null);
                }
                self.evaluate_deterministic_criteria(&mut updated);
                let mut ev_refs = self.indexed_evidence_refs_for_plan(&updated);
                let has_model_review = updated["successCriteria"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|c| c["kind"] == "model_review");
                // Read-only web evidence is unreadable by the independent
                // verifier; these sessions are delivered on the gate (ADR 137 D1).
                let verifier_not_required =
                    crate::acceptance::independent_verifier_not_required(&updated);
                let gate_passed = self.admit_review(&mut updated);
                if gate_passed
                    && !verifier_not_required
                    && (verifier_model.is_some()
                        || peer_runtime::model_catalog::has_role_model_config(
                            &self.data_home,
                            "verifier",
                            self.profiles
                                .read(workspace_id)
                                .and_then(|p| p.model_policy)
                                .as_ref(),
                        )
                        || has_model_review
                        || crate::acceptance::browser_review_required(&updated))
                {
                    // Keep plan status non-terminal while verifying so watchdog/UI
                    // never project premature `result_ready` or wake before verification ends.
                    updated["status"] = json!("executing");
                    updated["delegationOrigin"]["phase"] = json!("verifying");
                    let run_id = Self::record_verifier_run(&mut updated);
                    if !owns_lease() {
                        return Err(ProjectError::code("LEASE_REQUIRED"));
                    }
                    verification = self.register_verification(
                        workspace_id,
                        session_id,
                        &plan_id,
                        run_id.clone(),
                        cancel,
                        &owns_lease,
                    )?;
                    self.write_plan(&updated)?;
                    let started = if updated["checkpointRun"].is_string() {
                        // A bound checkpoint is a narrow projection, not the transient verifier input.
                        let saved = self.read_plan(&plan_id)?;
                        if saved["checkpointRun"] != updated["checkpointRun"]
                            || saved["checkpointVersion"].as_u64()
                                != updated["checkpointVersion"]
                                    .as_u64()
                                    .and_then(|v| v.checked_add(1))
                            || saved["runner"]["verifierRuns"] != updated["runner"]["verifierRuns"]
                        {
                            return Err(ProjectError::code("session_state_changed"));
                        }
                        updated["checkpointVersion"] = saved["checkpointVersion"].clone();
                        saved
                    } else {
                        updated.clone()
                    };
                    drop(transition.take());
                    self.verify_plan_boxed(
                        &mut updated,
                        &mut ev_refs,
                        &run_id,
                        None,
                        verifier_model,
                        verification.token(),
                    )
                    .await;
                    transition = Some(self.transition_lock()?);
                    if !owns_lease() {
                        return Err(ProjectError::code("LEASE_REQUIRED"));
                    }
                    if self.read_plan(&plan_id)? != started {
                        return Err(ProjectError::code("session_state_changed"));
                    }
                } else if gate_passed
                    && verifier_not_required
                    && updated["delegationOrigin"]["independentVerifier"] != "failed"
                {
                    // A failed mechanical check keeps its repair path; nothing else
                    // claims an independent verdict that was never requested.
                    updated["delegationOrigin"]["independentVerifier"] = json!("not_required");
                    if updated["verificationV2"].is_object() {
                        let reason = if updated["delegationOrigin"]["readOnly"] == true {
                            "read_only_web_evidence"
                        } else {
                            "owner_review_direct"
                        };
                        updated["verificationV2"]["semantic_verification"] =
                            json!({"state":"skipped","reason":reason});
                    }
                } else if gate_passed
                    && !verifier_not_required
                    && updated["verificationV2"].is_object()
                {
                    updated["verificationReport"] = json!({"error":"MODEL_UNAVAILABLE"});
                    updated["delegationOrigin"]["independentVerifier"] = json!("infra_unavailable");
                    updated["verificationV2"]["semantic_verification"] =
                        json!(gate::verdict(&updated["verificationReport"]));
                }
                if let Some(evidence) = self.finish_delivery_review(&mut updated, review, &ev_refs)
                {
                    ev_refs.insert(evidence);
                }
                if let (Some(original), Some(exit)) = (solo_plan.as_ref(), solo_exit.as_ref()) {
                    if !gate_passed
                        || !verifier_not_required
                        || updated["delegationOrigin"]["independentVerifier"] != "not_required"
                        || cancel.is_cancelled()
                        || !owns_lease()
                    {
                        return Err(super::standalone::lost());
                    }
                    let used = original["delegationOrigin"]["workerTurnsUsed"]
                        .as_u64()
                        .unwrap_or(0)
                        .saturating_add((outcome.tool_calls as u64).max(1));
                    if let Some(next) = self.advance_standalone(
                        original,
                        exit,
                        &episode.0,
                        (used, max_turns.unwrap_or_default() as u64),
                    )? {
                        *pending = Some(Pending::Standalone(next));
                        path_lease_guard.keep_alive();
                        return Ok(outcome);
                    }
                }
                Self::complete_worker_plan(&mut updated, ev_refs);
            } else {
                updated["status"] = json!(final_status);
                updated["delegationOrigin"]["phase"] = json!(final_status);
                Self::apply_worker_terminal_failure(
                    &mut updated,
                    &mut outcome,
                    final_status,
                    delivery_failure,
                    &at,
                );
                Self::refresh_terminal_task_progress(&mut updated, final_status);
            }
            let _transition = transition;
            if updated["delegationOrigin"]["matterId"].is_string() {
                let token = worker_lease
                    .as_ref()
                    .and_then(super::worker_lease::WorkerRunLease::token);
                let isolated = (isolated_start
                    && !cancel.is_cancelled()
                    && (final_status == "completed"
                        || (final_status == "failed"
                            && outcome.stop["error"] == updated["failure"]["code"])))
                    .then_some(&episode.0);
                if let Some(claim) = self.persist_episode_terminal(&mut updated, token, isolated)? {
                    let prior = start
                        .clone()
                        .ok_or_else(|| ProjectError::code("OUTCOME_UNKNOWN"))?;
                    *pending = Some(Pending::Matter(super::peer_opening::PendingTurn {
                        claim,
                        prior,
                        key: episode.0.key.clone(),
                    }));
                    if let Some(lease) = &mut worker_lease {
                        lease.retain();
                    }
                    path_lease_guard.keep_alive();
                }
            } else {
                self.persist_terminal_transition(&mut updated, "worker")?;
            }
        }
        Ok(outcome)
    }
}
