//! One native worker episode. Goal/business acceptance belongs to the existing
//! verifier workflow, never to the final model sentence or CLI exit status.
use super::*;
use crate::{
    CancellationToken,
    canonical_history::project_history,
    execution_budget::EpisodeBudget,
    model::NativeModel,
    providers::{EffectFuture, EffectOutcome, PreparedEffect, ProviderRegistry},
    usage_accounting::{RuntimeUsageAccounting, UsageSnapshot},
};
use peer_store::{ConversationStore, ResourceReservation};
use std::{future::Future, pin::Pin, time::Duration};
pub trait PermissionInput {
    /// The host can present a typed, local, one-time project creation review.
    fn supports_project_creation_review(&self) -> bool {
        false
    }

    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>>;

    /// Direct conversation hosts call this after the wait, including on timeout.
    /// Surfaces that lend their foreground slice must reacquire it here.
    fn resume_after_decision(&mut self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {})
    }
}

pub struct EpisodeOutcome {
    pub status: &'static str,
    pub content: String,
    pub tool_calls: usize,
    pub stop: Value,
    pub usage: UsageSnapshot,
    pub lifetime_usage: Option<Value>,
    pub context_accounting: Value,
    pub failure_detail: Option<String>,
}
pub(crate) use crate::capability::now;
pub(super) mod hook_message;
mod hooks;
mod turn_host;
impl NativeSessionHost {
    pub async fn run_episode(
        &mut self,
        plan_id: &str,
        model: &NativeModel,
        permission: &mut impl PermissionInput,
        max_turns: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, HostError> {
        self.mcp_credentials = None;
        if max_turns.is_some_and(|limit| limit == 0 || limit > 1000) {
            return Err(HostError("invalid_max_turns"));
        }

        let current = self.current(plan_id, &now())?;
        let facts = &current.goal.facts;
        let origin = &facts["delegationOrigin"];
        let policy = peer_store::PolicyStore::new(&self.home)
            .read_existing(&current.resource.workspace_id)?;
        if origin["parentConversationId"] != policy.conversation_id {
            return Err(HostError("native_nested_context_unsupported"));
        }
        if model.model_id()
            != origin["modelSelection"]["worker"]["modelId"]
                .as_str()
                .unwrap_or("")
        {
            return Err(HostError("model_selection_unavailable"));
        }
        if facts["status"] != "executing"
            || origin["phase"] != "running"
            || facts["inheritanceStopped"] == true
            || facts["rawCheckpointDeclared"] == true
            || control(&current).is_object()
        {
            return Err(HostError("native_execution_requires_fresh_admission"));
        }
        let raw = self
            .goals
            .read_context(plan_id, &current.goal.source_revision)?;
        for name in ["developer-settings.json", "permissions"] {
            if self.home.join(name).exists() {
                return Err(HostError("native_capability_inventory_unsupported"));
            }
        }
        let mcp_inventory = peer_store::McpRegistryStore::new(&self.home).read()?;
        let mcp_credentials = crate::mcp_oauth::CredentialEpoch::open(
            &self.home,
            &current.resource.execution,
            &mcp_inventory.source_revision,
        )
        .map_err(HostError)?;
        self.mcp_credentials = Some(mcp_credentials.clone());
        if !raw["deliveryBinding"].is_null()
            || !raw["requestedUserInput"].is_null()
            || !raw["runner"]["verificationContinuation"].is_null()
            || !origin["memorySnapshotId"].is_null()
        {
            return Err(HostError("native_execution_context_unsupported"));
        }
        let work_id = origin["workId"]
            .as_str()
            .ok_or(HostError("work_budget_host_unavailable"))?;
        let work = &current.journal.state["works"][work_id];
        EpisodeBudget::validate_existing(&work["budget"])?;
        if !work.is_object() || crate::execution_budget::worker_work_stopped(work) {
            return Err(HostError("work_execution_stopped"));
        }
        if !matches!(
            work["state"].as_str(),
            Some(
                "runnable"
                    | "waiting_children"
                    | "waiting_user"
                    | "retry_wait"
                    | "paused"
                    | "budget_limited"
                    | "blocked_system"
                    | "delivered"
                    | "cancelled"
                    | "coalesced"
            )
        ) {
            return Err(HostError("native_work_state_unsupported"));
        }
        if !unsettled(&current).is_empty()
            || work["budget"]["attempts"]
                .as_object()
                .is_some_and(|a| !a.is_empty())
            || !work["nativeCheckpointRef"].is_null()
            || !work["checkpointRef"].is_null()
        {
            return Err(HostError("native_execution_recovery_required"));
        }
        let binding = &origin["coordinationBinding"];
        let transition = current.journal.state["transitions"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .find(|t| t["executionEpoch"] == binding["executionEpoch"])
            .ok_or(HostError("execution_revision_stale"))?;
        if transition["phase"] != "ready"
            || !crate::coordination::execution_binding_current(
                &current.journal.state["mandates"][work_id],
                transition,
                binding,
            )
        {
            return Err(HostError("execution_revision_stale"));
        }
        let conversation = facts["conversationId"]
            .as_str()
            .ok_or(HostError("access_identity_invalid"))?
            .to_owned();
        let metadata = ConversationStore::new(&self.home)
            .read_metadata(&conversation)?
            .metadata
            .ok_or(HostError("out_of_scope"))?;
        if metadata["role"] != "work_session"
            || metadata["workspaceId"] != current.resource.workspace_id
            || metadata["parentConversationId"] != policy.conversation_id
        {
            return Err(HostError("out_of_scope"));
        }
        let history = ConversationStore::new(&self.home).read_execution_history(&conversation)?;
        if history.history.excluded_from_message_id.is_some() {
            return Err(HostError("native_execution_recovery_required"));
        }
        let projected = project_history(&history.history.messages).map_err(HostError)?;
        model
            .validate_saved_media(&projected)
            .map_err(|e| HostError(e.code))?;
        let workspace = self.read_workspace(plan_id, &now())?;
        let hooks = peer_store::HookConfig::observe(&self.home, &workspace)
            .map_err(|_| HostError("native_hook_config_invalid"))?;
        let skills =
            std::sync::Arc::new(peer_store::SkillCatalog::observe(&self.home, &workspace)?);
        // The registered Source owns prompt settings and workspace guidance.
        // Unported settings and Context inventories remain explicit blockers.
        let instructions = crate::system_context::instructions::ProjectInstructions::observe_host(
            &workspace, &self.home, cancel,
        )
        .map_err(HostError)?;
        let peer_settings = workspace.join(".peer");
        if peer_settings.exists()
            && std::fs::read_dir(peer_settings)
                .map_err(|_| HostError("native_project_context_source_unsupported"))?
                .any(|entry| {
                    entry.is_err() || entry.is_ok_and(|entry| entry.file_name() != "hooks.json")
                })
        {
            return Err(HostError("native_project_context_source_unsupported"));
        }
        for name in [".claude", ".agents"] {
            if workspace.join(name).exists() {
                return Err(HostError("native_project_context_source_unsupported"));
            }
        }
        let mut context_pipeline = crate::cognition::ContextPipeline::open(
            &self.home,
            &conversation,
            origin["modelSelection"]["worker"]["providerId"]
                .as_str()
                .ok_or(HostError("model_selection_unavailable"))?,
            model,
        )?;
        let lease = self.journal.lease().record();
        let epoch = format!("{}:{}", lease.host_id, lease.acquired_at);
        let recorder = crate::recorder::local_recorder(&lease.host_id, &lease.acquired_at)
            .await
            .ok_or(HostError("native_recorder_unavailable"))?;
        let native_recorder = json!({"schemaVersion":1,"runtime":"peer-native","execution":facts["execution"],"recorder":recorder});
        let protected = raw["deliveryBinding"]["executionIsolation"] == "worktree";
        let worker_diagnostics = current.resource.read_only
            && origin["agentKind"].as_str().is_none_or(|k| k == "worker")
            && origin["remote"] != true
            && origin["background"] != true
            && !protected;
        let mut providers = ProviderRegistry::with_extensions(
            &mcp_inventory,
            &native_recorder,
            &self.home,
            mcp_credentials.clone(),
            skills.clone(),
            if worker_diagnostics {
                crate::providers::ShellHostMode::ReadOnlyConversation
            } else {
                crate::providers::ShellHostMode::Work
            },
        )?;
        if protected {
            let bound = raw["deliveryBinding"]["worktreePath"]
                .as_str()
                .map(Path::new);
            if bound != Some(workspace.as_path()) {
                return Err(HostError("runtime_scope_unverified"));
            }
            let mut scope = crate::providers::WriteScope::open(&self.home, &workspace, plan_id)?;
            if let Some(origin) = raw["originWorkspacePath"].as_str() {
                let _ = scope.allow_read_root(Path::new(origin));
            }
            providers.confine_writes(scope);
        }
        let projection = if current.resource.read_only {
            providers.project_read_only(worker_diagnostics)?
        } else {
            providers.project_for_mode(crate::providers::RuntimeMode::Goal, None)?
        };
        if origin["capabilityAdmission"]["required"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|v| !projection.has_capability(v.as_str().unwrap_or("")))
        {
            return Err(HostError(if current.resource.read_only {
                "read_only"
            } else {
                "native_capability_inventory_unsupported"
            }));
        }
        if self.resources.has_claim(&current.resource)?
            && !self.resources.admitted(&current.resource, &epoch)?
        {
            return Err(HostError("execution_resource_owner_unknown"));
        }
        let reserved = self.resources.reserve(
            &current.resource,
            ResourceReservation {
                host_epoch: &epoch,
                scopes: &[],
                record_conflict: false,
            },
            &now(),
        )?;
        if reserved["allowed"] != true {
            return Err(HostError("execution_resource_busy"));
        }
        if !self.resources.activate(&current.resource, &epoch, &now())? {
            return Err(HostError("execution_resource_owner_unknown"));
        }
        let attempt = self
            .live
            .begin(&current.resource.execution)
            .map_err(|_| HostError("execution_resource_owner_unknown"))?;
        let cancellation = attempt.cancellation();
        self.journal.append(&current.journal,&json!({"kind":"coordination_transition","operationId":transition["operationId"],"expectedPhase":"ready","patch":{"phase":"started","updatedAt":now()}}),milliseconds(&now())?,&NativeCoordinationReducer,None)?;
        let budget = EpisodeBudget {
            work: work_id.into(),
            attempt: uuid::Uuid::new_v4().to_string(),
            plan: plan_id.into(),
            session: current.resource.execution.session_id.clone(),
            native_recorder,
        };
        let stream = format!("native-{}", uuid::Uuid::new_v4());
        let usage_attribution = json!({"id":stream,"streamId":stream,"at":now(),"modelProviderId":origin["modelSelection"]["worker"]["modelProviderId"],"groupId":origin["modelSelection"]["worker"]["providerId"],"model":model.model_id(),"role":"work_session","workspaceId":current.resource.workspace_id});
        let billing_scope = super::billing::BillingScope {
            conversation: &conversation,
            attribution: &usage_attribution,
        };
        let mut usage_accounting = RuntimeUsageAccounting::default();
        let definitions = projection.definitions();
        let skill_names = projection.skill_names();
        let frame = super::cognition_host::GoalRequestFrame {
            mcp_revision: &mcp_inventory.source_revision,
            mcp_credentials: &mcp_credentials,
            plan: plan_id,
            goal_revision: &current.goal.source_revision,
            goal: &raw,
            workspace: &workspace,
            instructions: &instructions,
            budget: &budget,
            billing: &billing_scope,
            model,
            tools: &definitions,
            skills: &skills,
            hooks: &hooks,
            skill_names: &skill_names,
            owned: &cancellation,
            external: cancel,
        };
        let run = {
            let mut host = turn_host::GoalTurnHost {
                host: self,
                frame: &frame,
                pipeline: &mut context_pipeline,
                providers: &mut providers,
                projection: &projection,
                permission,
                epoch: &epoch,
                stream: &stream,
                origin,
                transition,
                binding,
                usage: &mut usage_accounting,
                system: None,
                reminder: None,
            };
            crate::turn_loop::run(&mut host, max_turns, &cancellation, cancel).await
        };
        // Completion owns the actual attempt. Stop drains its real handles;
        // errors leave canonical pending dispatches/unknown intact.
        let background = self
            .drain_work_background_shells(&current.resource, &cancellation, cancel)
            .await;
        let latest_usage = billing_scope.snapshot(&budget, usage_accounting.snapshot().turn_total);
        let finished = budget.finish(
            self,
            &now(),
            latest_usage.as_ref().ok().and_then(Option::as_ref),
        );
        attempt.finish();
        #[cfg(feature = "test-fixtures")]
        self.billing_crash_fixture("before_stop");
        // Stop is attempted before potentially long billing I/O; its failure
        // also must not discard an already observed provider charge.
        let stopped = async {
            let operation = format!("native-pause-{}", uuid::Uuid::new_v4());
            self.begin_stop(plan_id, "pause", &operation, "host:native-exec", &now())
                .await?;
            self.drain_stop(plan_id, &operation, Duration::from_secs(5), &now())
                .await?;
            let stop = self.settle_stop(plan_id, &operation, &now())?;
            self.settle_finished_recorders(&stop)?;
            if stop["phase"] != "settled" {
                return Err(HostError("execution_outcome_unknown"));
            }
            self.persist_episode_pause(plan_id, &stop)?;
            Ok(stop)
        }
        .await;
        #[cfg(feature = "test-fixtures")]
        self.billing_crash_fixture("before_ledger");
        if usage_accounting.has_known_usage()
            && let Some(receipt) = self.persist_turn_usage(
                &conversation,
                &usage_accounting.snapshot().turn_total,
                &usage_attribution,
            )
        {
            #[cfg(feature = "test-fixtures")]
            if std::env::var("PEER_NATIVE_USAGE_FAULT").as_deref() == Ok("hold:after_ready")
                && self.home.join(".native-cli-fixture").is_file()
            {
                let _ = self
                    .wait_owned(
                        tokio::time::timeout(Duration::from_secs(10), cancel.cancelled()),
                        &cancellation,
                        cancel,
                    )
                    .await?;
            }
            // The independent source survives removal of this journal reference.
            let _ = self.acknowledge_current_usage(&budget, &receipt);
        }
        let stop = stopped?;
        // Neither a budget-write error nor a billing-write error may skip stop.
        finished?;
        background?;
        let lifetime_usage = metadata
            .get("lifetimeUsage")
            .filter(|value| value.is_object())
            .cloned();
        if cancel.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        let outcome = run?;
        context_pipeline.finish(&self.home)?;
        Ok(EpisodeOutcome {
            status: outcome.stop.as_str(),
            failure_detail: outcome.exhausted_input_detail(),
            content: outcome.content,
            tool_calls: outcome.tool_calls,
            stop,
            usage: usage_accounting.snapshot(),
            lifetime_usage,
            context_accounting: context_pipeline.capacity.snapshot(milliseconds(&now())?),
        })
    }
    #[cfg(feature = "test-fixtures")]
    fn billing_crash_fixture(&self, point: &str) {
        if std::env::var("PEER_NATIVE_BILLING_CRASH").ok().as_deref() == Some(point)
            && self.home.join(".native-cli-fixture").is_file()
        {
            std::process::exit(77);
        }
    }
    fn append_episode_message(&self, conversation: &str, message: &Value) -> Result<(), HostError> {
        let store = ConversationStore::new(&self.home);
        let snapshot = store.read_execution_history(conversation)?;
        store.commit_execution_message(&snapshot, message, &now(), None)?;
        Ok(())
    }
    pub(super) fn persist_episode_pause(
        &self,
        plan: &str,
        control: &Value,
    ) -> Result<(), HostError> {
        let current = self.current(plan, &now())?;
        let projector = TuiGoalProjector::new(&now()).map_err(HostError)?;
        self.goals
            .prepare_execution_mirror(
                self.journal.lease(),
                plan,
                &current.goal.source_revision,
                &projector,
                None,
            )?
            .commit(GoalExecutionFact::ManagedPause(control), &now(), None)?;
        Ok(())
    }
    pub(super) async fn wait_owned<F: Future>(
        &mut self,
        future: F,
        owned: &CancellationToken,
        external: &CancellationToken,
    ) -> Result<F::Output, HostError> {
        self.wait_effect(future, owned, external, None).await
    }
    async fn launch_effect(
        &mut self,
        mut effect: Box<dyn PreparedEffect>,
        context: super::effect_wait::EffectHost<'_>,
        owned: &CancellationToken,
        external: &CancellationToken,
    ) -> Result<EffectOutcome, HostError> {
        let super::effect_wait::EffectHost {
            grant,
            resource,
            input,
            reads,
            budget,
            dispatch,
            hooks,
        } = context;
        let call = grant.facts()["toolCallId"]
            .as_str()
            .ok_or(HostError("access_identity_invalid"))?;
        let args = effect.args().clone();
        let metadata = effect.handle_metadata();
        let handle = effect.handle().map(str::to_owned);
        let background = effect.background_shell();
        if background && !self.can_start_work_background_shell() {
            return Ok(EffectOutcome::not_dispatched("shell_task_limit"));
        }
        let command = if effect.owned_command() {
            let process = budget.prepare_process(
                self,
                call,
                dispatch,
                handle
                    .as_deref()
                    .ok_or(HostError("native_process_owner_unknown"))?,
                background.then(|| grant.facts()),
                &now(),
            )?;
            Some(super::command_process::CommandOwner {
                budget,
                call,
                dispatch,
                owner: process.owner,
            })
        } else {
            None
        };
        let shell = effect
            .foreground_shell()
            .then_some(super::foreground_shell::ShellDispatch {
                budget,
                call,
                dispatch,
            });
        let effect_cancel = if background {
            owned.child_token()
        } else {
            owned.clone()
        };
        let (mut port, mut receiver) =
            crate::effect_admission::EffectAdmission::channel(&effect_cancel);
        let shell_revocation = shell.as_ref().map(|_| port.observe_revocations());
        port.owner = if shell.is_some() {
            Some(budget.shell_owner()?)
        } else {
            command.as_ref().map(|c| c.owner.clone())
        };
        effect.admission(port);
        if let Some(handle) = handle.as_deref() {
            let mut record = json!({"handleId":handle,"toolCallId":call,"state":"active"});
            if let Some(metadata) = metadata {
                record["nativeMcp"] = metadata;
            }
            self.resources.mark_handle(resource, &record, &now())?;
            let (send, mut recv) = tokio::sync::oneshot::channel();
            let (startup, mut started_background) = tokio::sync::oneshot::channel();
            let mut startup = background.then_some(startup);
            let mut cancel_if_untracked = background.then(|| effect_cancel.clone().drop_guard());
            let (start, started) = tokio::sync::oneshot::channel::<EffectFuture>();
            let registration = self.live.track_handle(
                &resource.execution,
                handle,
                call,
                effect_cancel.clone(),
                async move {
                    let future = started.await.map_err(|_| ())?;
                    let outcome = future.await;
                    let ended = outcome.ended;
                    let _ = send.send(outcome);
                    if ended { Ok(()) } else { Err(()) }
                },
            );
            if registration.is_err() {
                self.resources.mark_handle(
                    resource,
                    &json!({"handleId":handle,"toolCallId":call,"state":"ended"}),
                    &now(),
                )?;
                if background && let Some(command) = &command {
                    self.command_completed(command)?;
                    return Ok(EffectOutcome::not_dispatched(
                        "execution_resource_owner_unknown",
                    ));
                }
                return Ok(EffectOutcome::failed("execution_resource_owner_unknown"));
            }
            // Registry capacity and the actual completion owner exist BEFORE
            // spawn. No rejected registration can leave an unowned child.
            let future = match effect.start(
                crate::providers::ProviderCall::new(grant.conversation_id(), call, &now()),
                effect_cancel.clone(),
            ) {
                Ok(future) => future,
                Err(e) => Box::pin(async move { EffectOutcome::failed(e.0) }),
            };
            start
                .send(future)
                .map_err(|_| HostError("execution_outcome_unknown"))?;
            let (outcome, started) = self
                .wait_effect(
                    async {
                        tokio::select! {
                            biased;
                            Ok(started) = &mut started_background, if background => Ok((started, true)),
                            result = &mut recv => result.map(|ended| (ended, false)),
                        }
                    },
                    owned,
                    external,
                    Some(super::effect_wait::AuthorizationWait {
                        receiver: &mut receiver,
                        grant,
                        args: &args,
                        resource,
                        input,
                        reads,
                        command: command.as_ref(),
                        shell: shell.as_ref(),
                        shell_revocation: shell_revocation.as_ref(),
                        background_start: background.then_some(&mut startup),
                        hooks,
                    }),
                )
                .await?
                .map_err(|_| HostError("execution_outcome_unknown"))?;
            if started {
                let command = command.ok_or(HostError("shell_background_start_unproven"))?;
                self.track_work_background_shell(
                    handle,
                    &command,
                    grant,
                    resource,
                    super::background_shell::BackgroundWorker {
                        cancel: effect_cancel,
                        _cancel_if_dropped: cancel_if_untracked
                            .take()
                            .expect("background worker guard"),
                        completion: recv,
                    },
                );
                return Ok(outcome);
            }
            if outcome.ended {
                if let Some(command) = &command {
                    self.command_completed(command)?;
                }
                self.resources.mark_handle(
                    resource,
                    &json!({"handleId":handle,"toolCallId":call,"state":"ended"}),
                    &now(),
                )?;
                self.live
                    .acknowledge_ended_handle(&resource.execution, handle)
                    .map_err(|_| HostError("execution_stop_unconfirmed"))?;
            }
            Ok(outcome)
        } else {
            match effect.start(
                crate::providers::ProviderCall::new(grant.conversation_id(), call, &now()),
                owned.clone(),
            ) {
                Ok(future) => {
                    self.wait_effect(
                        future,
                        owned,
                        external,
                        Some(super::effect_wait::AuthorizationWait {
                            receiver: &mut receiver,
                            grant,
                            args: &args,
                            resource,
                            input,
                            reads,
                            command: command.as_ref(),
                            shell: shell.as_ref(),
                            shell_revocation: shell_revocation.as_ref(),
                            background_start: None,
                            hooks,
                        }),
                    )
                    .await
                }
                Err(e) => Ok(EffectOutcome::failed(e.0)),
            }
        }
    }
}

#[cfg(test)]
mod heartbeat_tests {
    use super::*;
    use peer_store::{
        AcquireLease, CoordinationStore, ExecutionResourceStore, HostIdentity, HostLeaseStore,
        HostSurface,
    };

    #[tokio::test]
    async fn immediately_ready_operation_renews_an_already_due_persisted_heartbeat() {
        let root = tempfile::tempdir().unwrap();
        ExecutionResourceStore::initialize(root.path(), None).unwrap();
        let owner = HostIdentity::new(
            "heartbeat-test",
            HostSurface::Tui,
            std::process::id(),
            "test",
        )
        .unwrap();
        let AcquireLease::Acquired { token, .. } = HostLeaseStore::new(root.path())
            .acquire("workspace", &owner, 1000)
            .unwrap()
        else {
            panic!("isolated lease held")
        };
        let before = token.record().heartbeat_at.clone();
        let mut journal = CoordinationStore::new(token);
        journal
            .initialize(&crate::coordination::NativeCoordinationReducer, None)
            .unwrap();
        let mut host = NativeSessionHost::open(
            root.path(),
            journal,
            crate::live_execution::ExecutionRegistry::default(),
        )
        .unwrap();
        let cancel = CancellationToken::new();
        assert_eq!(
            host.wait_owned(async { 7 }, &cancel, &cancel)
                .await
                .unwrap(),
            7
        );
        let record = HostLeaseStore::new(root.path())
            .inspect("workspace")
            .unwrap()
            .unwrap();
        assert_ne!(record.heartbeat_at, before);
        assert_eq!(
            record.heartbeat_at,
            host.journal.lease().record().heartbeat_at
        );
        assert!(!cancel.is_cancelled());
    }
}
