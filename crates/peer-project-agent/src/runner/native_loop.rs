use super::turn_commit::*;
use super::*;
pub(super) struct ExecutionAccess<'a> {
    pub(super) providers: Vec<Box<dyn CapabilityProvider>>,
    pub(super) runtime: NativeConversationRuntime,
    pub(super) host_epoch: &'a str,
    pub(super) capability_policy: &'a Option<crate::profile::BotCapabilityPolicy>,
    pub(super) remote: bool,
    pub(super) global: bool,
    pub(super) group_context: bool,
    pub(super) non_git_global: bool,
    pub(super) direct_reissue: Option<peer_runtime::conversation_host::DirectTurnRecovery>,
    pub(super) recovered_approval: Option<direct_recovery::SavedApproval>,
    pub(super) projection_mode: ToolProjectionMode,
    pub(super) initial_packs: Vec<String>,
    pub(super) still_owns_turn: &'a (dyn Fn() -> bool + Send + Sync),
    pub(super) preempted: Option<&'a AtomicBool>,
    pub(super) matter: &'a crate::matter::MatterService,
}
type PromptBuilder<'a> =
    dyn Fn(Option<&str>, u64, bool) -> (String, String, SectionFingerprints) + 'a;

pub(super) struct PromptState<'a> {
    pub(super) memory_send: MemorySendContext,
    pub(super) system_prompt: String,
    pub(super) context_id: &'a str,
    pub(super) compaction_epoch: u64,
    pub(super) fingerprints: SectionFingerprints,
    pub(super) continuity_summary: Option<String>,
    pub(super) continuity_memory_free: bool,
    pub(super) is_autonomous_wake: bool,
    pub(super) window: Option<u64>,
    pub(super) managed_indexes: &'a [crate::matter::memory::ManagedPromptIndex],
    pub(super) memories: &'a [crate::memory::MemoryItem],
    pub(super) memory_enabled: bool,
    pub(super) agent_messages: &'a [Value],
    pub(super) memory_is_current: &'a (dyn Fn() -> bool + Sync),
    pub(super) build_context: &'a PromptBuilder<'a>,
    pub(super) build_system_prompt: &'a PromptBuilder<'a>,
}
pub(super) struct HistoryState {
    pub(super) handoff_index: Option<usize>,
    pub(super) committed_message_ids: Vec<Option<String>>,
    pub(super) live_messages: Vec<Value>,
    pub(super) wake_event_ids: Vec<String>,
    pub(super) has_yielded_slice: bool,
    pub(super) resumed: Option<(ProviderCheckpoint, Vec<Value>)>,
    pub(super) progress: peer_runtime::progress::StallDetector,
    pub(super) activity_preview_budget: PreviewBudget,
    pub(super) intake_digest: String,
}
impl ProjectAgentRunner {
    pub(super) async fn run_native_loop(
        &self,
        mut scope: TurnScope<'_>,
        access: ExecutionAccess<'_>,
        prompt: PromptState<'_>,
        history: HistoryState,
        commit: CommitContext,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let TurnScope {
            opts,
            model,
            cancel,
            turn_id,
            ref turn_state,
            isolated,
            thread,
            ref logical,
            ref work_id,
            provider_scope,
            now_ms,
            conv_store,
            current_input_anchors,
            frozen_runtime,
            matter_context,
            ref mut trial_guard,
            is_preempted,
            yield_count,
            memory_epoch,
            ref resumed_from,
        } = scope;
        let ExecutionAccess {
            mut providers,
            runtime,
            host_epoch,
            capability_policy,
            remote,
            global,
            group_context,
            non_git_global,
            direct_reissue,
            recovered_approval,
            projection_mode,
            initial_packs,
            still_owns_turn,
            preempted,
            matter,
        } = access;
        let PromptState {
            mut memory_send,
            mut system_prompt,
            context_id,
            mut compaction_epoch,
            mut fingerprints,
            mut continuity_summary,
            mut continuity_memory_free,
            is_autonomous_wake,
            window,
            managed_indexes,
            memories,
            memory_enabled,
            agent_messages,
            memory_is_current,
            build_context,
            build_system_prompt,
        } = prompt;
        let HistoryState {
            mut handoff_index,
            mut committed_message_ids,
            mut live_messages,
            wake_event_ids,
            has_yielded_slice,
            resumed,
            mut progress,
            mut activity_preview_budget,
            intake_digest,
        } = history;
        let permission_port = self
            .direct_permission_factory
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .map_or_else(
                || Box::new(UnavailablePermission) as Box<dyn PermissionInput>,
                |factory| factory(opts.workspace_id),
            );
        providers.push(Box::new(crate::pages::tools::PageTools {
            home: self.data_home.clone(),
            workspace: opts.workspace_id.to_owned(),
            epoch: Some(host_epoch.to_owned()),
            coordination: Arc::clone(&self.coordination),
            listener: self
                .page_changed_listener
                .lock()
                .ok()
                .and_then(|slot| slot.clone()),
            remote,
            update_target: isolated.and_then(|context| context.page_output.clone()),
        }));
        if global
            && opts.kind == "user"
            && !opts.user_inputs.is_empty()
            && opts
                .user_inputs
                .iter()
                .all(|input| matches!(input.surface.as_str(), "desktop" | "tui" | "quick_chat"))
            && direct_reissue.is_none()
            && logical.as_ref().is_some_and(|t| t.task.is_none())
            && let Some(main_conversation_id) =
                global_tools::registered_main(&self.data_home, opts.workspace_id)
            && main_conversation_id == opts.conversation_id
        {
            providers.push(Box::new(global_tools::GlobalTools {
                home: self.data_home.clone(),
                workspace_id: opts.workspace_id.to_owned(),
                conversation_id: opts.conversation_id.to_owned(),
                main_conversation_id,
                supervisor: Arc::clone(&self.supervisor),
                statuses: Arc::clone(&self.statuses),
                activities: Arc::clone(&self.activities),
                coordination: Arc::clone(&self.coordination),
                epoch: host_epoch.to_owned(),
                review_available: permission_port.supports_project_creation_review(),
            }));
        }
        let pending_approval = Arc::new(Mutex::new(None));
        let mut permission = direct_recovery::ContinuationPermission {
            logical: logical.clone(),
            port: permission_port,
            pending: Arc::clone(&pending_approval),
        };
        let registered_project_tools: Vec<_> = providers
            .iter()
            .flat_map(|provider| provider.manifests())
            .filter_map(|(_, manifest)| manifest["capabilityId"].as_str().map(str::to_owned))
            .collect();
        let allowlist = |activated: &[String]| {
            let mut capabilities = crate::skill_packs::direct_allowlist(
                projection_mode,
                &initial_packs,
                activated,
                &registered_project_tools,
                memory_is_current(),
            );
            if global
                || thread.is_some()
                || opts.kind != "user"
                || current_input_anchors.is_empty()
                || opts
                    .user_inputs
                    .iter()
                    .any(|i| crate::matter::tools::explicitly_without_matter(&i.text))
                || isolated.is_some_and(|context| context.background)
            {
                capabilities.retain(|id| id != "local.matter.matter_create");
            }
            if !logical.as_ref().is_some_and(|t| {
                t.owner_reply.is_some() && t.task.as_ref().map(|(id, _)| id.as_str()) == thread
            }) || isolated.is_some()
                || remote
            {
                capabilities.retain(|id| id != "local.matter.matter_cite_reply");
            }
            capabilities.retain(|id| {
                !id.starts_with("local.group.")
                    || (!remote
                        && isolated.is_none()
                        && thread.is_none()
                        && opts.holds_lease
                        && opts.kind == "user"
                        && !current_input_anchors.is_empty()
                        && logical
                            .as_ref()
                            .and_then(|t| t.group_access.as_ref())
                            .is_some_and(|a| {
                                a.writes()
                                    || matches!(
                                        id.as_str(),
                                        "local.group.read" | "local.group.list"
                                    )
                            }))
            });
            if !logical.as_ref().is_some_and(|t| t.roster_user)
                || isolated.is_some()
                || thread.is_some()
                || current_input_anchors.is_empty()
            {
                capabilities.retain(|id| !id.starts_with("local.bot.roster_"));
            }
            if non_git_global {
                capabilities.retain(|id| id != "local.git.query");
            }
            for id in &registered_project_tools {
                if global_tools::CAPABILITIES.contains(&id.as_str()) && !capabilities.contains(id) {
                    capabilities.push(id.clone());
                }
            }
            if remote || isolated.is_some() {
                capabilities
                    .retain(|id| !crate::routine_tools::CAPABILITIES.contains(&id.as_str()));
            }
            if remote {
                capabilities.retain(|id| {
                    crate::orchestration::services::tool_for(id).is_none()
                        && !matches!(id.as_str(), "local.page.create" | "local.page.update")
                        && (!crate::verifier::WORKER_CAPABILITY_CEILING.contains(&id.as_str())
                            || crate::verifier::READ_ONLY_CAPABILITY_CEILING.contains(&id.as_str()))
                });
            }
            if isolated.is_some() {
                capabilities.retain(|id| {
                    !matches!(
                        id.as_str(),
                        "local.memory.write"
                            | "local.memory.propose"
                            | "local.memory.remember"
                            | "local.memory.forget"
                    )
                });
            }
            if let Some(ceiling) = isolated.and_then(|context| context.capability_ceiling.as_ref())
            {
                capabilities.retain(|id| ceiling.contains(id));
            }
            if group_context && isolated.is_none_or(|ctx| ctx.capability_ceiling.is_none()) {
                capabilities.push("local.interaction.request_user_input".into());
            }
            if thread.is_some() {
                // The bound review command is filtered again at dispatch. Creation,
                // arbitrary patches and unscoped dossier tools remain unavailable.
                let review = "local.matter.update_matter";
                if registered_project_tools.iter().any(|id| id == review)
                    && !capabilities.iter().any(|id| id == review)
                {
                    capabilities.push(review.into());
                }
                capabilities.retain(|id| crate::matter::tools::bound_capability(id));
            }
            capabilities
        };
        let recovered_tool = direct_reissue
            .as_ref()
            .zip(recovered_approval.as_ref())
            .map(|(proof, saved)| {
                let (call_id, call) = proof.call();
                (
                    call_id.to_owned(),
                    peer_runtime::model::ModelToolCall {
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                        native_chat: Some((saved.native_id.clone(), call.arguments.to_string())),
                    },
                )
            });
        let startup_packs = recovered_approval
            .as_ref()
            .map_or_else(|| initial_packs.clone(), |saved| saved.active_packs.clone());
        let startup_mounts = recovered_approval
            .as_ref()
            .map_or_else(Vec::new, |saved| saved.requested_mounts.clone());
        let initial_allowlist = allowlist(&startup_packs);
        let mut direct = match runtime
            .begin_direct_turn_with_recovery(
                DirectTurnOptions {
                    workspace_id: opts.workspace_id,
                    workspace: opts.workspace_path,
                    conversation_id: opts.conversation_id,
                    turn_id,
                    host_epoch,
                    holds_lease: still_owns_turn,
                    allowlist: &initial_allowlist,
                },
                &mut permission,
                None,
                cancel,
                providers,
                direct_reissue,
            )
            .await
        {
            Ok(executor) => Some(executor),
            Err(error) if error.0 == "CANCELLED" && cancel.is_cancelled() => None,
            Err(error) => return Err(error.into()),
        };
        if let Some(executor) = &mut direct {
            if !remote
                && isolated.is_none()
                && recovered_approval.is_none()
                && opts.kind == "user"
                && current_input_anchors.len() == 1
                && opts.user_inputs.len() == 1
            {
                let owner = &opts.user_inputs[0];
                if matches!(owner.surface.as_str(), "desktop" | "quick_chat" | "tui") {
                    executor.bind_file_instruction(&owner.input_id, &owner.text);
                }
            }
            if global {
                executor.require_global_local_approval();
            }
            if isolated.is_some_and(|context| context.background) {
                executor.require_background_approval();
            }
            memory_send.direct_projection =
                Some((executor.projection_guard()?, capability_policy.clone()));
        }
        let mounted = direct.as_mut().map_or_else(Vec::new, |executor| {
            if remote
                || isolated.is_some_and(|context| {
                    context.capability_ceiling.is_some() && context.bus_origin.is_none()
                })
            {
                executor.restrict_remote();
                Vec::new()
            } else if isolated.is_some_and(|ctx| ctx.bus_origin.is_some()) {
                Vec::new()
            } else {
                direct_projection::mounted_definitions(executor.projection())
            }
        });
        let projection_allowlist = |mut caps: Vec<String>| {
            if projection_mode == ToolProjectionMode::Full {
                caps.retain(|id| id != direct_projection::ACTIVATE_MOUNTS);
            }
            if !mounted.is_empty() {
                caps.push(direct_projection::ACTIVATE_MOUNTS.to_owned());
            }
            caps
        };
        if let Ok(mut state) = turn_state.lock() {
            state.activated_packs.clone_from(&startup_packs);
            state.requested_mounted_tools.clone_from(&startup_mounts);
            state.mounted_tools = direct_projection::catalog(model, &mounted)?;
        }
        let mut tools_json = if let Some(direct) = direct.as_mut() {
            direct_projection::reproject(
                direct,
                model,
                &projection_allowlist(initial_allowlist.clone()),
                &mounted,
                &startup_mounts,
            )?
        } else {
            json!([])
        };
        let mut foreground_cost = ForegroundCost::new();
        let mut settled_local_calls = Vec::new();
        let mut evidenced_results = Vec::new();
        let mut question = None;
        let mut observed_activated_packs = startup_packs.len();
        let mut observed_mounted_requests = startup_mounts;
        let mut pack_activation_free_rounds = 0usize;

        let mut live = LiveHistory::default();
        let mut accounting = RuntimeUsageAccounting::default();
        let mut model_trace = ModelTrace::default();

        let mut total_tool_calls = 0usize;
        let mut final_end = TurnEndKind::Yielded;
        let mut rounds_record: Vec<Value> = Vec::new();
        let mut public_updates: Vec<Value> = Vec::new();
        let mut public_update_chars = 0usize;
        let mut opening = None;
        let mut cooperative_yield = false;
        let mut observed_projects = false;

        // Saved pairs belong to the current attempt window.
        let resumed = recovered_approval
            .map(|saved| {
                let checkpoint = saved.provider_checkpoint;
                let messages = checkpoint.canonical_messages().unwrap_or_default();
                (checkpoint, messages)
            })
            .or(resumed);
        if resumed.is_some() || recovered_tool.is_some() || has_yielded_slice {
            handoff_index = None;
        }
        let (mut provider_checkpoint, replay_reads) = match resumed {
            Some((checkpoint, messages)) => {
                for id in checkpoint.memory_free_ids(&messages) {
                    memory_send.memory_free_calls.insert(id);
                }
                let same_memory = memory_enabled
                    && checkpoint.memory_epoch == Some(memory_epoch)
                    && crate::memory::proposal::refs_current(
                        &self.data_home,
                        opts.workspace_id,
                        opts.workspace_path,
                        &checkpoint.memory_refs,
                    )
                    && matter.admits_memory(&checkpoint.memory_refs).is_ok();
                let messages = if same_memory {
                    for reference in &checkpoint.memory_refs {
                        if !memory_send.memory_refs.contains(reference) {
                            memory_send.memory_refs.push(reference.clone());
                        }
                    }
                    messages
                } else {
                    memory_send.safe_history(&messages)
                };
                let reads = provider_checkpoint::completed_reads(&messages);
                committed_message_ids.extend(std::iter::repeat_n(None, messages.len()));
                live_messages.extend(messages);
                (Some(checkpoint), reads)
            }
            None if (opts.kind == "user" && !current_input_anchors.is_empty())
                || !wake_event_ids.is_empty() =>
            {
                let mut checkpoint =
                    ProviderCheckpoint::new(model, opts.conversation_id, current_input_anchors);
                checkpoint.wake_event_ids = wake_event_ids;
                checkpoint.memory_epoch = memory_enabled.then_some(memory_epoch);
                (Some(checkpoint), Vec::new())
            }
            None => (None, Vec::new()),
        };
        let failure_ctx = TurnFailureCtx {
            runtime: frozen_runtime.as_ref(),
            model_provider: model.provider_id(),
            matter_id: matter_context.as_ref().and_then(|m| m["matterId"].as_str()),
            interruption: Mutex::default(),
            conv_store,
            workspace_id: opts.workspace_id,
            conversation_id: opts.conversation_id,
            turn_id,
            turn_kind: opts.kind,
            input_anchors: current_input_anchors,
            provider_scope,
            now_ms,
            preempted,
            failure_hold: Mutex::new(None),
            failure_card_in_thread: AtomicBool::new(false),
            failure_card_write_failed: AtomicBool::new(false),
            halt_foreground: AtomicBool::new(false),
            count_circuit: AtomicBool::new(false),
            provider_code: Mutex::new(None),
            provider_param: Mutex::new(None),
        };

        let mut unobserved_agent_messages: Vec<_> = agent_messages
            .iter()
            .filter_map(|message| message["messageId"].as_str().map(str::to_owned))
            .collect();
        let mut delivery_repair_used = false;
        let mut protocol_repair_attempts = 0usize;
        let mut round = 0usize;

        // Never restart a yielded turn from scratch if its native history is
        // missing or no longer matches the selected route.
        if has_yielded_slice && resumed_from.is_none() && recovered_tool.is_none() {
            trial_guard.active = false;
            final_end =
                self.record_turn_failure(&failure_ctx, "yield_checkpoint_unavailable", cancel);
        }
        let mut recovered_tool = recovered_tool;
        let mut recovered_call_id = None;
        let mut lease_interrupted = false;

        let mut pending_progress_reminder = progress.reminder_pending();
        while matches!(final_end, TurnEndKind::Yielded) {
            round += 1;
            if cancel.is_cancelled() {
                final_end = if is_preempted() {
                    TurnEndKind::Preempted
                } else {
                    TurnEndKind::UserStopped
                };
                break;
            }
            self.set_activity_phase(opts.workspace_id, "thinking", None, false);
            if progress.stalled() {
                final_end = self.record_turn_failure_with_detail(
                    &failure_ctx,
                    peer_runtime::progress::STALLED,
                    Some("连续操作未取得新进展。已停止这个执行分支，保留最后有效结果。"),
                    None,
                    None,
                    cancel,
                );
                break;
            }
            memory_send.progress_reminder =
                std::mem::take(&mut pending_progress_reminder).then(|| progress.reminder());
            let handoff_slot = handoff_index.take();
            let round_shape = if handoff_slot.is_some() {
                ModelRequestShape::Handoff
            } else if !observed_projects && live_messages.len() > 2 {
                ModelRequestShape::CompactAtContextPressure
            } else {
                ModelRequestShape::Standard
            };
            let mut driver_round = None;
            let model_turn = if let Some((call_id, call)) = recovered_tool.take() {
                recovered_call_id = Some(call_id);
                Some(peer_runtime::model::ModelTurn::recovered_tool_call(call))
            } else {
                peer_runtime::harness::RuntimeCatalog::native_driver(frozen_runtime.as_ref())
                    .map_err(ProjectError::code)?;
                match self
                    .call_model_with_retry(
                        model,
                        opts.workspace_id,
                        opts.conversation_id,
                        &system_prompt,
                        round_shape,
                        &live_messages,
                        &tools_json,
                        &live,
                        &mut accounting,
                        &mut model_trace,
                        cancel,
                        (context_id, compaction_epoch, &fingerprints),
                        &memory_send,
                    )
                    .await
                {
                    Ok((t, k)) => {
                        driver_round = k;
                        Some(t)
                    }
                    Err(err) if handoff_slot.is_some() => {
                        let mut failure = err;
                        if handoff::may_compress(&failure) && !cancel.is_cancelled() {
                            let slot = handoff_slot.expect("handoff index was set");
                            let retry = async {
                                let turn = logical::current(opts.conversation_id)
                                    .ok_or_else(|| ModelError::new("HANDOFF_SOURCE_UNAVAILABLE"))?;
                                let history = live_messages
                                    .get(slot)
                                    .and_then(|v| v["content"].as_str())
                                    .ok_or_else(|| {
                                        ModelError::new("HANDOFF_CONTEXT_UNAVAILABLE")
                                    })?;
                                let (summary, epoch) = handoff::compress_once(
                                    &turn,
                                    opts.workspace_path,
                                    history,
                                    &failure,
                                    &mut accounting,
                                    &mut model_trace,
                                    cancel,
                                )
                                .await?;
                                compaction_epoch = epoch;
                                live_messages[slot]["content"] = json!(summary);
                                self.call_model_with_retry(
                                    model,
                                    opts.workspace_id,
                                    opts.conversation_id,
                                    &system_prompt,
                                    ModelRequestShape::Handoff,
                                    &live_messages,
                                    &tools_json,
                                    &live,
                                    &mut accounting,
                                    &mut model_trace,
                                    cancel,
                                    (context_id, compaction_epoch, &fingerprints),
                                    &memory_send,
                                )
                                .await
                            }
                            .await;
                            match retry {
                                Ok((t, k)) => {
                                    driver_round = k;
                                    Some(t)
                                }
                                Err(retry) => {
                                    failure = handoff::after_compression(retry);
                                    trial_guard.active = false;
                                    handoff::observe_failure(
                                        opts.conversation_id,
                                        &failure,
                                        cancel,
                                    );
                                    final_end = self.record_model_turn_failure(
                                        &failure_ctx,
                                        &failure,
                                        cancel,
                                    );
                                    break;
                                }
                            }
                        } else {
                            trial_guard.active = false;
                            handoff::observe_failure(opts.conversation_id, &failure, cancel);
                            final_end =
                                self.record_model_turn_failure(&failure_ctx, &failure, cancel);
                            break;
                        }
                    }
                    Err(err)
                        if (err.code == COMPACTION_DUE
                            || err.code == "context_length_exceeded"
                            || err.context_overflow_status.is_some())
                            && !observed_projects
                            && live_messages.len() > 1 =>
                    {
                        match self
                            .compact_bot_history(
                                model,
                                conv_store,
                                opts.conversation_id,
                                (continuity_summary.as_deref(), continuity_memory_free),
                                &mut compaction_epoch,
                                &mut live_messages,
                                &mut committed_message_ids,
                                &mut accounting,
                                &mut model_trace,
                                cancel,
                                opts.workspace_id,
                                &memory_send,
                            )
                            .await
                        {
                            Ok(Some(done)) => {
                                continuity_summary = Some(done.summary);
                                continuity_memory_free = done.memory_free;
                                compaction_epoch = done.compaction_epoch;
                                if done.memory_free {
                                    let (prompt, tail, _) = build_context(
                                        continuity_summary.as_deref(),
                                        compaction_epoch,
                                        false,
                                    );
                                    memory_send.safe_prompt = prompt;
                                    memory_send.safe_dynamic = tail;
                                }
                                (system_prompt, memory_send.dynamic, fingerprints) =
                                    build_system_prompt(
                                        continuity_summary.as_deref(),
                                        compaction_epoch,
                                        continuity_memory_free,
                                    );
                                live = LiveHistory::default();
                            }
                            Ok(None) if err.code == COMPACTION_DUE => {}
                            Ok(None) => {
                                trial_guard.active = false;
                                final_end =
                                    self.record_model_turn_failure(&failure_ctx, &err, cancel);
                                break;
                            }
                            Err(compact_err) => {
                                trial_guard.active = false;
                                final_end = self.record_model_turn_failure(
                                    &failure_ctx,
                                    &compact_err,
                                    cancel,
                                );
                                break;
                            }
                        }
                        match self
                            .call_model_with_retry(
                                model,
                                opts.workspace_id,
                                opts.conversation_id,
                                &system_prompt,
                                ModelRequestShape::Standard,
                                &live_messages,
                                &tools_json,
                                &live,
                                &mut accounting,
                                &mut model_trace,
                                cancel,
                                (context_id, compaction_epoch, &fingerprints),
                                &memory_send,
                            )
                            .await
                        {
                            Ok((turn, k)) => {
                                driver_round = k;
                                Some(turn)
                            }
                            Err(retry_err) => {
                                trial_guard.active = false;
                                final_end = self.record_model_turn_failure(
                                    &failure_ctx,
                                    &retry_err,
                                    cancel,
                                );
                                break;
                            }
                        }
                    }
                    Err(err) if err.code == "model_empty_response" && opts.kind == "user" => None,
                    Err(err)
                        if should_settle_quiet_wake_empty_response(
                            opts.kind,
                            err.code,
                            cancel.is_cancelled(),
                            total_tool_calls,
                            opts.wake_events,
                        ) =>
                    {
                        // Background wake prompts instruct the model to keep quiet when nothing
                        // actionable changed. Settle cleanly as Yielded (allowing
                        // `needs_wake_failure_fallback` below to still report genuinely failed
                        // sessions) so inbox cursors advance instead of tripping the breaker.
                        final_end = TurnEndKind::Yielded;
                        break;
                    }
                    Err(err) => {
                        trial_guard.active = false;
                        final_end = self.record_model_turn_failure(&failure_ctx, &err, cancel);
                        break;
                    }
                }
            };

            if model_turn.is_some()
                && !unobserved_agent_messages.is_empty()
                && self
                    .coordination
                    .mark_agent_messages_observed(
                        opts.workspace_id,
                        opts.conversation_id,
                        &unobserved_agent_messages,
                    )
                    .is_ok()
            {
                unobserved_agent_messages.clear();
            }
            let content = model_turn.as_ref().map_or("", |turn| turn.content.as_str());
            let leaked_protocol = has_literal_tool_call_syntax(content);
            if cancel.is_cancelled() {
                rounds_record.push(json!({
                    "text": content,
                    "toolCalls": [],
                }));
                final_end = if is_preempted() {
                    TurnEndKind::Preempted
                } else {
                    TurnEndKind::UserStopped
                };
                break;
            }

            if model_turn.as_ref().is_none_or(|turn| turn.calls.is_empty()) {
                rounds_record.push(json!({
                    "text": content,
                    "toolCalls": [],
                }));
                if leaked_protocol && protocol_repair_attempts < 2 {
                    protocol_repair_attempts += 1;
                    self.set_activity_phase(opts.workspace_id, "thinking", Some(""), false);
                    live_messages.push(json!({
                            "role": "user",
                            "content": "Your previous response emitted raw tool-call markup (such as DSML or XML tags) in plain text instead of structured tool calls. Do NOT output <｜DSML｜...>, <|DSML|...>, <tool_call>, <function_calls>, <invoke>, or <parameter> tags in text. Either invoke tools using the native structured tool-calling interface, or reply directly in plain prose.",
                        }));
                    committed_message_ids.push(None);
                    round = round.saturating_sub(1);
                    continue;
                }
                if leaked_protocol
                    && opts.kind == "user"
                    && strip_literal_tool_call_blocks(content).trim().is_empty()
                {
                    trial_guard.active = false;
                    final_end =
                        self.record_turn_failure(&failure_ctx, "unsupported_tool_response", cancel);
                    break;
                }
                crate::memory::proposal::extract_missed(&self.data_home, turn_state, model, cancel)
                    .await;
                let delivery = match turn_state.lock() {
                    Ok(mut state) => commit_natural_reply(
                        &self.data_home,
                        &self.supervisor,
                        &mut state,
                        content,
                        opts.wake_events,
                    ),
                    Err(_) => Err(ProjectError::code("turn_state_unavailable")),
                };
                match delivery {
                    Ok(NaturalReplyOutcome::Committed(text)) => {
                        push_public_update(&mut public_updates, &mut public_update_chars, &text);
                    }
                    Ok(NaturalReplyOutcome::QuietSettled) => {
                        final_end = TurnEndKind::QuietSettled {
                            reason: if is_autonomous_wake {
                                "autonomous_step_quiet"
                            } else {
                                "no_reply_marker"
                            }
                            .into(),
                        };
                    }
                    Ok(NaturalReplyOutcome::NeedsRepair(instruction)) if !delivery_repair_used => {
                        delivery_repair_used = true;
                        self.set_activity_phase(opts.workspace_id, "thinking", Some(""), false);
                        live_messages.push(json!({"role": "user", "content": instruction}));
                        committed_message_ids.push(None);
                        round = round.saturating_sub(1);
                        continue;
                    }
                    Ok(NaturalReplyOutcome::NeedsRepair(_)) => {
                        trial_guard.active = false;
                        let code = if leaked_protocol {
                            "unsupported_tool_response"
                        } else {
                            "empty_model_response"
                        };
                        final_end = self.record_turn_failure(&failure_ctx, code, cancel);
                    }
                    Ok(NaturalReplyOutcome::NoReply) => {}
                    Err(err) => {
                        trial_guard.active = false;
                        final_end = self.record_turn_failure(&failure_ctx, err.code, cancel);
                    }
                }
                break;
            }

            let mut model_turn = model_turn.expect("nonempty tool calls require a model turn");
            // Only the provider's public text channel can supply an opening.
            // ModelDelta::Thinking and structured reply drafts are never narration.
            if opts.kind == "user" && yield_count == 0 && round == 1 && !leaked_protocol {
                let text = tool_preview::reply_draft(&model_turn.content);
                if !text.trim().is_empty() {
                    opening = Some(text);
                }
            }
            let mut assistant_tool_calls = Vec::new();
            let mut native_calls = Vec::new();
            let mut native_results = Vec::new();
            let mut tool_results = Vec::new();
            let mut round_tool_records = Vec::new();
            let mut executed_ids = Vec::new();
            let mut stop_loop = false;
            let mut round_progress = Vec::new();
            let mut all_pack_activations = true;

            let Some(direct) = direct.as_mut() else {
                break;
            };
            let calls = std::mem::take(&mut model_turn.calls);
            let had_reply_draft = calls.iter().any(|call| call.name == "post_reply");
            for mut call in calls {
                if cancel.is_cancelled() {
                    final_end = if is_preempted() {
                        TurnEndKind::Preempted
                    } else {
                        TurnEndKind::UserStopped
                    };
                    stop_loop = true;
                    break;
                }
                if call.name != "read_tool_result" {
                    total_tool_calls = total_tool_calls.saturating_add(1);
                }
                let is_reissued = recovered_call_id.is_some();
                let call_id = recovered_call_id
                    .take()
                    .unwrap_or_else(|| format!("tc-{}", uuid::Uuid::new_v4()));
                let rejected_coordination = matches!(
                    call.name.as_str(),
                    "escalate_worker_question" | "message_session" | "cancel_session"
                )
                    && peer_runtime::parent_coordination::coordination_payload_sensitive(
                        &call.arguments,
                    );
                let rejected_arguments = rejected_coordination.then(|| {
                    call.native_chat = None;
                    std::mem::replace(&mut call.arguments, json!({}))
                });
                let cap_id = direct
                    .projection()
                    .capability(&call.name)
                    .unwrap_or("unknown")
                    .to_owned();
                // The projection is narrowed as soon as an observation settles.
                // Calls from the same model batch must respect that boundary as well.
                let blocked_observation_call = observed_projects && cap_id == "unknown";
                let record =
                    peer_runtime::providers::browser::argument_record(&cap_id, &call.arguments);
                let (native_id, native_args) = match (call.native_chat.take(), record.as_ref()) {
                    (native, Some(safe)) => (
                        native.map_or_else(|| call_id.clone(), |(id, _)| id),
                        safe.to_string(),
                    ),
                    (Some(native), None) => native,
                    (None, None) => (call_id.clone(), call.arguments.to_string()),
                };
                let native_id = if native_calls.iter().any(|c: &Value| c["id"] == native_id)
                    || provider_checkpoint
                        .as_ref()
                        .is_some_and(|checkpoint| checkpoint.has_call_id(&native_id))
                {
                    call_id.clone()
                } else {
                    native_id
                };
                if !is_reissued
                    && call.name == "read_file"
                    && let Some((_, content)) = replay_reads
                        .iter()
                        .find(|(args, _)| args == &call.arguments)
                {
                    if let Ok(replayed) = serde_json::from_str::<Value>(content)
                        && let Some(fact) = peer_runtime::progress::ProgressFact::settled(
                            &call.name,
                            &call.arguments,
                            &json!({"status":"success","output":replayed}),
                            &call_id,
                        )
                    {
                        round_progress.push(fact);
                    }
                    assistant_tool_calls
                        .push(json!({"id": call_id, "name": call.name, "arguments": native_args}));
                    tool_results.push(json!({"role": "tool", "toolCallId": call_id, "name": call.name, "content": content}));
                    native_calls.push(json!({"id": native_id, "type": "function", "function": {"name": call.name, "arguments": native_args}}));
                    native_results.push(
                        json!({"role": "tool", "tool_call_id": native_id, "content": content}),
                    );
                    all_pack_activations = false;
                    let output = serde_json::from_str::<Value>(content).unwrap_or(Value::Null);
                    remember_turn_action(
                        turn_state.as_ref(),
                        opts.workspace_path,
                        "read_file",
                        Some("success"),
                        &output,
                        &call.arguments,
                    );
                    continue;
                }
                let started_at = now_iso();
                let started_ms = parse_iso_ms(&started_at).unwrap_or(0);
                let observation_call = matches!(
                    call.name.as_str(),
                    "list_project_bots" | "inspect_project_bot"
                );
                let preview_args = if observation_call {
                    Value::Null
                } else {
                    record.unwrap_or_else(|| call.arguments.clone())
                };
                let input_preview = ToolPreview::new(&preview_args);
                let mut trace = reply_trace::tool(
                    &call.name,
                    &input_preview.value,
                    opts.workspace_path,
                    &self.data_home,
                );
                let tool_summary = trace
                    .command_preview
                    .as_deref()
                    .or(trace.target_summary.as_deref());
                if let Some(t) = logical {
                    t.check()?;
                }
                if let Some(k) = driver_round.as_mut()
                    && !k.request(&call_id, &call.name, None)
                {
                    return Err(ProjectError::code("runtime_invalid_transition"));
                }
                self.record_activity_tool_start(
                    opts.workspace_id,
                    &call_id,
                    &call.name,
                    tool_summary,
                    &started_at,
                    activity_preview_budget.project(&input_preview, INPUT_LIMIT),
                    Some(&trace),
                    None,
                );

                let call_name = call.name.clone();
                if call_name == "post_reply" {
                    crate::memory::proposal::extract_missed(
                        &self.data_home,
                        turn_state,
                        model,
                        cancel,
                    )
                    .await;
                }
                if let Some(arguments) = rejected_arguments {
                    call.arguments = arguments;
                }
                let handoff_tool = !rejected_coordination
                    && (matches!(call_name.as_str(), "spawn_session" | "dispatch_matter_run")
                        || (call_name == "message_session"
                            && call.arguments["intent"] == "followup"));
                let handoff_id = format!("handoff-{call_id}");
                // An approval reissue keeps its original Call ID and arguments.
                // Recover the already journaled facts without probing a newer
                // checkout or changing the prepared tool argument fingerprint.
                let recovered_handoff = if handoff_tool && is_reissued {
                    conv_store
                        .read_committed_message(opts.conversation_id, &handoff_id)?
                        .history
                        .messages
                        .into_iter()
                        .find(|row| {
                            row["kind"] == "direct_tool_step" && row["directHandoff"].is_object()
                        })
                        .and_then(|row| serde_json::from_value(row["directHandoff"].clone()).ok())
                } else {
                    None
                };
                let handoff_receipt = if recovered_handoff.is_some() {
                    direct
                        .close_writes_for_handoff()
                        .await
                        .map(|()| None)
                        .map_err(|error| error.0)
                } else if handoff_tool && !settled_local_calls.is_empty() {
                    match direct.close_writes_for_handoff().await {
                        Ok(()) => crate::direct_handoff::prepare(
                            opts.workspace_path,
                            &settled_local_calls,
                            &call_name,
                            &call.arguments,
                            cancel,
                        )
                        .await
                        .map(Some),
                        Err(error) => Err(error.0),
                    }
                } else {
                    Ok(None)
                };
                if let Some(path) =
                    direct_recovery::continuation_path(&self.data_home, opts.workspace_id, turn_id)
                    && let Ok(mut pending) = pending_approval.lock()
                {
                    let mut checkpoint = provider_checkpoint.clone();
                    if let Some(checkpoint) = &mut checkpoint
                        && !native_calls.is_empty()
                    {
                        checkpoint.messages.push(
                            json!({"role":"assistant","content":null,"tool_calls":native_calls}),
                        );
                        checkpoint.messages.extend(native_results.iter().cloned());
                    }
                    let (active_packs, requested_mounts) = turn_state
                        .lock()
                        .map(|state| {
                            (
                                state.activated_packs.clone(),
                                state.requested_mounted_tools.clone(),
                            )
                        })
                        .unwrap_or_default();
                    *pending = Some(direct_recovery::ApprovalContinuation {
                        path,
                        call_id: call_id.clone(),
                        checkpoint,
                        native_id: native_id.clone(),
                        active_packs,
                        requested_mounts,
                    });
                }
                let progress_args = call.arguments.clone();
                let direct_result = match handoff_receipt {
                    _ if blocked_observation_call => {
                        direct
                            .reject(call_id.clone(), &call_name, "source_not_admitted")
                            .await
                    }
                    Ok(receipt) => {
                        let handoff = if let Some((facts, receipt)) = receipt {
                            logical::record(
                                conv_store,
                                opts.conversation_id,
                                &json!({
                                    "id":handoff_id,
                                    "kind":"direct_tool_step", "role":"assistant", "content":"",
                                    "turnId":turn_id, "createdAt":started_at,
                                    "directHandoff":receipt,
                                }),
                                &started_at,
                                None,
                            )?;
                            Some(facts)
                        } else {
                            recovered_handoff
                        };
                        if let Some(facts) = handoff {
                            turn_state
                                .lock()
                                .map_err(|_| ProjectError::code("turn_state_unavailable"))?
                                .pending_handoff = Some((call_id.clone(), facts));
                        }
                        direct.execute_with_id(call_id.clone(), call).await
                    }
                    Err(code) => direct.reject(call_id.clone(), &call_name, code).await,
                };
                let completed_clock = Instant::now();
                let completed_at = now_iso();
                let ended_ms = parse_iso_ms(&completed_at).unwrap_or(started_ms);
                let direct_result = match direct_result {
                    Ok(result) => result,
                    Err(error) if error.0 == "project_host_lease_changed" => {
                        lease_interrupted = true;
                        stop_loop = true;
                        break;
                    }
                    Err(error) => {
                        provider_checkpoint = None;
                        let status = if cancel.is_cancelled() {
                            "cancelled"
                        } else {
                            "unknown"
                        };
                        let failure = json!({"ok": false, "status": status, "code": error.0});
                        if let Some(k) = driver_round.as_mut() {
                            k.complete(&call_id, &call_name, false, &failure, 0);
                        }
                        reply_trace::complete(&mut trace, &failure, false);
                        trace.status = Some(status.into());
                        self.record_activity_tool_finish(
                            opts.workspace_id,
                            &call_id,
                            false,
                            &completed_at,
                            activity_preview_budget
                                .project(&ToolPreview::new(&failure), RESULT_LIMIT),
                            Some(&trace),
                            Some((ended_ms, ended_ms, 0)),
                            None,
                            None,
                        );
                        remember_turn_action(
                            turn_state.as_ref(),
                            opts.workspace_path,
                            &call_name,
                            Some(status),
                            &failure,
                            &progress_args,
                        );
                        round_tool_records.push(json!({
                            "name": call_name, "toolCallId": call_id, "input": input_preview.value,
                            "result": failure, "trace": trace,
                            "startedAtMs": ended_ms, "endedAtMs": ended_ms, "durationMs": 0,
                        }));
                        final_end = if cancel.is_cancelled() {
                            if is_preempted() {
                                TurnEndKind::Preempted
                            } else {
                                TurnEndKind::UserStopped
                            }
                        } else {
                            self.record_turn_failure(&failure_ctx, error.0, cancel)
                        };
                        stop_loop = true;
                        break;
                    }
                };
                let workspace_tool = crate::verifier::WORKER_CAPABILITY_CEILING
                    .contains(&cap_id.as_str())
                    || cap_id.starts_with("local.skill.")
                    || cap_id.starts_with("local.mcp.");
                foreground_cost.observe(direct_result.admitted_at, workspace_tool);
                if group_context
                    && workspace_tool
                    && !direct_result.background
                    && direct_result.admitted_at.is_some()
                    && !direct_result.evidence_ref.is_empty()
                    && direct_result.result["status"] == "success"
                {
                    evidenced_results.push(crate::sha256_json(&json!([
                        cap_id,
                        direct_result.result["output"],
                    ])));
                }
                if workspace_tool
                    && direct_result.admitted_at.is_some()
                    && !direct_result.background
                {
                    settled_local_calls.push(json!({
                        "tool":call_name,
                        "status":direct_result.result["status"],
                        "path":direct_result.result["output"]["path"],
                        "evidenceRef":direct_result.evidence_ref,
                    }));
                }
                if !memory_send.memory_anchors_revoked
                    && direct_result.admitted_at.is_some()
                    && (matches!(
                        cap_id.as_str(),
                        "local.file.write"
                            | "local.file.edit"
                            | "local.file.trash"
                            | "local.shell.exec"
                    ) || cap_id.starts_with("local.mcp."))
                {
                    let refreshed = crate::matter::memory::budgeted_prompt_indexes(
                        &self.data_home,
                        opts.workspace_id,
                        opts.workspace_path,
                        parse_iso_ms(&now_iso()).unwrap_or(now_ms),
                        window,
                    );
                    let indexes_match = managed_indexes.iter().all(|index| {
                        refreshed.iter().any(|current| {
                            current.index.0 == index.index.0 && current.refs == index.refs
                        })
                    });
                    let file_anchors_match = memories
                        .iter()
                        .filter_map(|memory| memory.file_anchors.as_deref())
                        .flatten()
                        .all(|prior| {
                            crate::read_file_anchor(opts.workspace_path, &prior.path).is_some_and(
                                |current| {
                                    current.content_hash == prior.content_hash
                                        && current.commit == prior.commit
                                },
                            )
                        });
                    memory_send.memory_anchors_revoked = !indexes_match || !file_anchors_match;
                }
                let result = &direct_result.result;
                let success = result["status"] == "success";
                if !matches!(
                    call_name.as_str(),
                    ACTIVATE_SKILL_PACK_TOOL | "activate_mounted_tools"
                ) || !success
                {
                    all_pack_activations = false;
                }
                let mut tool_output = if success {
                    result["output"].clone()
                } else {
                    let error = &result["error"];
                    let mut output = result["output"].as_object().cloned().unwrap_or_default();
                    output.entry("ok").or_insert(json!(false));
                    output.entry("error").or_insert_with(|| {
                        if error["reasonCode"].is_string() {
                            error.clone()
                        } else {
                            error.get("code").cloned().unwrap_or(json!("tool_failed"))
                        }
                    });
                    if result["evidence"]["dispatchOutcome"] == "not_dispatched" {
                        output.insert("dispatchOutcome".into(), json!("not_dispatched"));
                    }
                    Value::Object(output)
                };
                if thread.is_some()
                    && workspace_tool
                    && success
                    && !direct_result.background
                    && !direct_result.evidence_ref.is_empty()
                    && let Some(output) = tool_output.as_object_mut()
                {
                    output.insert("evidenceRef".into(), json!(direct_result.evidence_ref));
                }
                if !direct_result.background
                    && let Some(fact) = peer_runtime::progress::ProgressFact::settled(
                        &call_name,
                        &progress_args,
                        result,
                        &call_id,
                    )
                {
                    round_progress.push(fact);
                }
                let is_project_observation =
                    matches!(cap_id.as_str(), global_tools::LIST | global_tools::INSPECT)
                        || (cap_id == "local.bus.list_bots"
                            && (global || tool_output["passiveInbox"].is_array()));
                let completed_observation = is_project_observation
                    && success
                    && (tool_output["ok"] == true
                        || tool_output["candidates"].is_array()
                        || cap_id == "local.bus.list_bots");
                if is_project_observation && success {
                    // A provider result is authoritative even if Memory was revoked.
                    // Mask model-supplied arguments from a memory-bearing request.
                    memory_send
                        .dispatch_receipts
                        .insert(call_id.clone(), tool_output.to_string());
                }
                if completed_observation {
                    if !observed_projects {
                        let packs = turn_state
                            .lock()
                            .map(|state| state.activated_packs.clone())
                            .unwrap_or_default();
                        let mut approved = projection_allowlist(allowlist(&packs));
                        approved.retain(|id| global_tools::observation_follow_up(id));
                        tools_json =
                            direct_projection::reproject(direct, model, &approved, &[], &[])?;
                    }
                    observed_projects = true;
                    provider_checkpoint = None;
                    model_trace.suppress_narration();
                    self.update_activity(opts.workspace_id, |act| {
                        reply_trace::clear_model_text(&mut act.model_spans);
                    });
                    if let Ok(mut state) = turn_state.lock() {
                        state.cross_project_observation = true;
                    }
                } else if !is_project_observation {
                    memory_send.remember_dispatch_receipt(&call_id, &cap_id, success, &tool_output);
                }
                let dispatch_duration = direct_result.admitted_at.map_or(0, |at| {
                    completed_clock.saturating_duration_since(at).as_millis() as u64
                });
                let dispatch_start = ended_ms
                    .saturating_sub(dispatch_duration as i64)
                    .max(started_ms);
                let observation_receipt = json!({"kind":"cross_project_observation","ok":tool_output["ok"],"code":tool_output["code"]});
                let result_preview = ToolPreview::new(if is_project_observation {
                    &observation_receipt
                } else {
                    &tool_output
                });
                let successful_step =
                    success && tool_output["ok"] != false && tool_output["success"] != false;
                if let Some(k) = driver_round.as_mut() {
                    k.complete(
                        &call_id,
                        &call_name,
                        successful_step,
                        result,
                        dispatch_duration,
                    );
                    if successful_step
                        && !direct_result.background
                        && direct_result.admitted_at.is_some()
                        && matches!(cap_id.as_str(), "local.file.write" | "local.file.edit")
                        && !direct_result.evidence_ref.is_empty()
                    {
                        k.file_receipt(&call_id, &result["output"]);
                    }
                }
                reply_trace::complete(&mut trace, &result_preview.value, successful_step);
                if direct_result.background || result["evidence"]["dispatchOutcome"] == "unknown" {
                    trace.status = Some("unknown".into());
                } else if result["status"] == "cancelled" {
                    trace.status = Some("cancelled".into());
                }
                self.record_activity_tool_finish(
                    opts.workspace_id,
                    &call_id,
                    successful_step,
                    &completed_at,
                    activity_preview_budget.project(&result_preview, RESULT_LIMIT),
                    Some(&trace),
                    Some((dispatch_start, ended_ms, dispatch_duration)),
                    None,
                    None,
                );
                // The trace is a display record; model history below still gets the
                // original tool output. Preserve objects for legacy round readers.
                remember_turn_action(
                    turn_state.as_ref(),
                    opts.workspace_path,
                    &call_name,
                    result["status"].as_str(),
                    &tool_output,
                    &progress_args,
                );
                round_tool_records.push(json!({
                    "name": call_name,
                    "input": input_preview.value,
                    "result": compact_persisted_tool_result(&result_preview.value),
                    "startedAtMs": dispatch_start,
                    "endedAtMs": ended_ms,
                    "durationMs": dispatch_duration,
                    "trace": trace,
                    "evidenceRef": direct_result.evidence_ref,
                    "toolCallId": call_id,
                    "capabilityId": cap_id,
                    "effectStatus": result["status"],
                    "dispatchOutcome": if direct_result.background { json!("unknown") } else { result["evidence"]["dispatchOutcome"].clone() },
                }));

                if tool_output["error"]
                    .as_str()
                    .is_some_and(|code| code.ends_with("outcome_unknown"))
                {
                    provider_checkpoint = None;
                }
                // Never echo rejected credential payloads into assistant call replay.
                let native_args = if result["status"] == "denied"
                    && (matches!(
                        cap_id.as_str(),
                        "local.file.write"
                            | "local.file.edit"
                            | "local.file.trash"
                            | "local.shell.exec"
                    ) || memory_secret_reason(&native_args).is_some()
                        || peer_store::memory_markdown::redact_credential_text(&native_args)
                            != native_args
                        || tool_preview::redact_text(&native_args) != native_args)
                {
                    "{}".to_owned()
                } else {
                    native_args
                };
                let content = serde_json::to_string(&tool_output).expect("JSON tool result");
                native_calls.push(json!({"id": native_id, "type": "function", "function": {"name": call_name, "arguments": native_args}}));
                native_results.push(provider_checkpoint::checkpoint_result(
                    &native_id, &call_id, &call_name, &cap_id, &content,
                ));
                executed_ids.push(call_id.clone());
                assistant_tool_calls.push(json!({
                    "id": call_id,
                    "name": call_name,
                    "arguments": native_args,
                }));
                tool_results.push(json!({
                    "role": "tool",
                    "toolCallId": call_id,
                    "name": call_name,
                    "content": content,
                }));

                if let Some(binding) = native_results.last().and_then(|r| r.get("browserCall")) {
                    if let Some(call) = assistant_tool_calls.last_mut() {
                        call["browserProviderCallId"] = binding["providerId"].clone();
                    }
                    if let Some(result) = tool_results.last_mut() {
                        result["browserProviderCallId"] = binding["providerId"].clone();
                    }
                }
                if tool_output["control"]["terminal"] == true {
                    if group_context && cap_id == "local.interaction.request_user_input" && success
                    {
                        let options: Vec<String> = tool_output["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .take(12)
                            .map(|value| value.chars().take(160).collect())
                            .collect();
                        question = Some(json!({
                            "questionId":call_id,
                            "text":tool_output["question"].as_str().unwrap_or_default().chars().take(2_000).collect::<String>(),
                            "options":options,
                        }));
                        final_end = TurnEndKind::QuietSettled {
                            reason: "request_user_input".into(),
                        };
                    }
                    stop_loop = true;
                    break;
                }
            }

            if let Some(k) = driver_round.as_mut() {
                // Lease loss is reconciled by the existing host journal.
                if lease_interrupted {
                    k.close(Some("runtime_attempt_effect_unknown")).ok();
                } else {
                    k.close(cancel.is_cancelled().then_some("CANCELLED"))?;
                }
            }
            if let Some(hint) = foreground_cost.hint(Instant::now())
                && let Ok(mut pending) = memory_send.foreground_hint.lock()
            {
                *pending = Some(hint);
            }

            if had_reply_draft
                && !turn_state
                    .lock()
                    .is_ok_and(|state| state.reply_committed_id.is_some())
            {
                self.update_activity(opts.workspace_id, |act| act.reply_text.clear());
            }
            let mut record = json!({"text":model_turn.content,"toolCalls":round_tool_records});
            if let Some(k) = driver_round
                && !k.artifacts.is_empty()
            {
                record["driverArtifacts"] = json!(k.artifacts);
            }
            rounds_record.push(record);

            if !assistant_tool_calls.is_empty() {
                memory_send.remember_calls(&assistant_tool_calls);
                let sanitized = neutralize_tool_call_syntax(&strip_literal_tool_call_blocks(
                    &peer_runtime::canonical_history::sanitize_assistant(&model_turn.content),
                ));
                let trimmed = peer_protocol::javascript_trim(&sanitized);
                if let Some(checkpoint) = &mut provider_checkpoint {
                    checkpoint.memory_refs.clone_from(&memory_send.memory_refs);
                    if memory_send.memory_free_attempt.load(Ordering::Relaxed) {
                        for result in &mut native_results {
                            result["memoryFree"] = json!(true);
                        }
                    }
                    checkpoint.messages.push(json!({"role": "assistant", "content": if trimmed.is_empty() { Value::Null } else { json!(trimmed) }, "tool_calls": native_calls}));
                    checkpoint.messages.extend(native_results);
                }
                if !trimmed.is_empty() {
                    live_messages.push(json!({
                        "role": "assistant",
                        "content": trimmed,
                    }));
                    committed_message_ids.push(None);
                }
                live_messages.push(json!({
                    "role": "assistant",
                    "content": Value::Null,
                    "toolCalls": assistant_tool_calls,
                }));
                committed_message_ids.push(None);
                let tool_count = tool_results.len();
                live_messages.extend(tool_results);
                committed_message_ids.extend(std::iter::repeat_n(None, tool_count));
                if !stop_loop && !executed_ids.is_empty() {
                    let history_val = json!({"messages": live_messages});
                    let _ = live.remember_projected_turn(
                        &history_val,
                        &executed_ids,
                        &mut model_turn,
                        |name| {
                            direct
                                .projection()
                                .capability(name)
                                .and_then(peer_protocol::browser::BrowserCapability::from_id)
                        },
                    );
                }
            }

            let (activated_now, requested_mounted_tools) = turn_state
                .lock()
                .map(|state| {
                    (
                        state.activated_packs.clone(),
                        state.requested_mounted_tools.clone(),
                    )
                })
                .unwrap_or_default();
            if activated_now.len() > observed_activated_packs
                || requested_mounted_tools != observed_mounted_requests
            {
                observed_activated_packs = activated_now.len();
                observed_mounted_requests = requested_mounted_tools;
                tools_json = direct_projection::reproject(
                    direct,
                    model,
                    &projection_allowlist(allowlist(&activated_now)),
                    &mounted,
                    &observed_mounted_requests,
                )?;
            }
            if projection_mode == ToolProjectionMode::Progressive
                && !stop_loop
                && all_pack_activations
                && !executed_ids.is_empty()
                && pack_activation_free_rounds < 2
            {
                pack_activation_free_rounds += 1;
                round = round.saturating_sub(1);
            }

            if stop_loop || cancel.is_cancelled() {
                break;
            }
            if !round_progress.is_empty() {
                use peer_runtime::progress::ProgressDecision;
                let decision = progress.settle_round(round_progress);
                let at = now_iso();
                let mut row = json!({
                    "id":format!("progress-{}", uuid::Uuid::new_v4()),
                    "kind":"execution_progress","role":"assistant","content":"","createdAt":at,
                    "turnId":turn_id,"workId":work_id,"progressKey":intake_digest,"hostProgress":progress,
                });
                if decision != ProgressDecision::Continue {
                    row["diagnostic"] = progress.diagnostic();
                }
                logical::record(conv_store, opts.conversation_id, &row, &at, None)?;
                pending_progress_reminder = decision == ProgressDecision::Remind;
                if decision == ProgressDecision::Stalled {
                    final_end = self.record_turn_failure_with_detail(
                        &failure_ctx,
                        peer_runtime::progress::STALLED,
                        Some("连续操作未取得新进展。已停止这个执行分支，保留最后有效结果。"),
                        None,
                        None,
                        cancel,
                    );
                    break;
                }
            }
            cooperative_yield = opts.kind == "user"
                && isolated.is_none()
                && round >= USER_SLICE_ROUNDS
                && !current_input_anchors.is_empty()
                && provider_checkpoint.as_ref().is_some_and(|checkpoint| {
                    checkpoint.canonical_messages().is_some()
                        && serde_json::to_vec(checkpoint)
                            .is_ok_and(|bytes| bytes.len() as u64 <= provider_checkpoint::MAX_BYTES)
                })
                && turn_state.lock().is_ok_and(|s| {
                    s.reply_committed_id.is_none() && s.waiting_session_ids.is_empty()
                });
            if cooperative_yield {
                break;
            }
        }

        if lease_interrupted {
            if let Some(executor) = direct.take() {
                executor.finish().await?;
            }
            self.dispose_activity(opts.workspace_id);
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }

        let needs_synthesis = (opts.kind == "user" || observed_projects)
            && !cooperative_yield
            && !cancel.is_cancelled()
            && !matches!(
                final_end,
                TurnEndKind::ReplyCommitted { .. }
                    | TurnEndKind::AwaitingChildren { .. }
                    | TurnEndKind::QuietSettled { .. }
                    | TurnEndKind::Preempted
                    | TurnEndKind::UserStopped
                    | TurnEndKind::Failed { .. }
                    | TurnEndKind::CircuitOpen
            )
            && turn_state
                .lock()
                .map(|s| s.reply_committed_id.is_none() && s.waiting_session_ids.is_empty())
                .unwrap_or(false);
        if needs_synthesis {
            self.set_activity_phase(opts.workspace_id, "thinking", None, false);
            let mut synthesis_messages = live_messages.clone();
            synthesis_messages.push(json!({
                "role": "user",
                "content": "Write the final natural plain-text reply directly to the user. Summarize verified findings and state what remains if incomplete. Do not output tool-call markup.",
            }));
            match self
                .call_model_with_retry(
                    model,
                    opts.workspace_id,
                    opts.conversation_id,
                    &system_prompt,
                    ModelRequestShape::Synthesis,
                    &synthesis_messages,
                    &json!([]),
                    &live,
                    &mut accounting,
                    &mut model_trace,
                    cancel,
                    (context_id, compaction_epoch, &fingerprints),
                    &memory_send,
                )
                .await
            {
                Ok((first_turn, _)) => {
                    let turn_to_finalize = if has_literal_tool_call_syntax(&first_turn.content)
                        && !cancel.is_cancelled()
                    {
                        rounds_record.push(json!({
                            "text": first_turn.content,
                            "toolCalls": [],
                        }));
                        self.set_activity_phase(opts.workspace_id, "thinking", Some(""), false);
                        let mut retry_messages = live_messages.clone();
                        retry_messages.push(json!({
                            "role": "user",
                            "content": "Your previous synthesis response emitted raw tool-call markup (DSML/XML), which is invalid here because tools are disabled. Write your final answer to the user strictly in plain prose without any <｜DSML｜...>, <|DSML|...>, <tool_call>, <function_calls>, <invoke>, or <parameter> tags.",
                        }));
                        let no_live = LiveHistory::default();
                        self.call_model_with_retry(
                            model,
                            opts.workspace_id,
                            opts.conversation_id,
                            &system_prompt,
                            ModelRequestShape::ProseSynthesisRetry,
                            &retry_messages,
                            &json!([]),
                            &no_live,
                            &mut accounting,
                            &mut model_trace,
                            cancel,
                            (context_id, compaction_epoch, &fingerprints),
                            &memory_send,
                        )
                        .await
                        .map(|(t, _)| t)
                    } else {
                        Ok(first_turn)
                    };
                    match turn_to_finalize {
                        Ok(t) => {
                            rounds_record.push(json!({
                                "text": t.content,
                                "toolCalls": [],
                            }));
                            {
                                let delivery = match turn_state.lock() {
                                    Ok(mut state) => commit_natural_reply(
                                        &self.data_home,
                                        &self.supervisor,
                                        &mut state,
                                        &t.content,
                                        opts.wake_events,
                                    ),
                                    Err(_) => Err(ProjectError::code("turn_state_unavailable")),
                                };
                                match delivery {
                                    Ok(NaturalReplyOutcome::Committed(text)) => {
                                        push_public_update(
                                            &mut public_updates,
                                            &mut public_update_chars,
                                            &text,
                                        );
                                    }
                                    Ok(NaturalReplyOutcome::QuietSettled) => {
                                        final_end = TurnEndKind::QuietSettled {
                                            reason: if is_autonomous_wake {
                                                "autonomous_step_quiet"
                                            } else {
                                                "no_reply_marker"
                                            }
                                            .into(),
                                        };
                                    }
                                    Ok(NaturalReplyOutcome::NeedsRepair(_)) => {
                                        trial_guard.active = false;
                                        let code = if has_literal_tool_call_syntax(&t.content) {
                                            "unsupported_tool_response"
                                        } else {
                                            "empty_model_response"
                                        };
                                        final_end =
                                            self.record_turn_failure(&failure_ctx, code, cancel);
                                    }
                                    Ok(_) => {}
                                    Err(err) => {
                                        trial_guard.active = false;
                                        final_end = self.record_turn_failure(
                                            &failure_ctx,
                                            err.code,
                                            cancel,
                                        );
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            trial_guard.active = false;
                            final_end = self.record_model_turn_failure(&failure_ctx, &err, cancel);
                        }
                    }
                }
                Err(err) => {
                    trial_guard.active = false;
                    final_end = self.record_model_turn_failure(&failure_ctx, &err, cancel);
                }
            }
        }

        let needs_wake_failure_fallback = opts.kind == "wake"
            && !cancel.is_cancelled()
            && !matches!(
                final_end,
                TurnEndKind::ReplyCommitted { .. }
                    | TurnEndKind::AwaitingChildren { .. }
                    | TurnEndKind::QuietSettled { .. }
                    | TurnEndKind::Preempted
                    | TurnEndKind::UserStopped
                    | TurnEndKind::Failed { .. }
                    | TurnEndKind::CircuitOpen
            )
            && turn_state
                .lock()
                .map(|s| s.reply_committed_id.is_none() && s.waiting_session_ids.is_empty())
                .unwrap_or(false);
        if needs_wake_failure_fallback
            && let Ok(mut state) = turn_state.lock()
            && let Err(err) = commit_wake_failure_notice(
                &self.data_home,
                &self.supervisor,
                &mut state,
                opts.wake_events,
            )
        {
            final_end = self.record_turn_failure(&failure_ctx, err.code, cancel);
        }

        if let Some(executor) = direct.take()
            && let Err(error) = executor.finish().await
            && !cancel.is_cancelled()
            && !matches!(final_end, TurnEndKind::Failed { .. })
        {
            final_end = self.record_turn_failure(&failure_ctx, error.0, cancel);
        }

        drop(direct);

        Box::pin(self.commit_native_turn(
            scope,
            commit,
            TurnResult {
                final_end,
                failure_ctx,
                observed_projects,
                rounds_record,
                public_updates,
                opening,
                cooperative_yield,
                public_update_chars,
                accounting,
                model_trace,
                total_tool_calls,
                evidenced_results,
                question,
                provider_checkpoint,
            },
        ))
        .await
    }
}
