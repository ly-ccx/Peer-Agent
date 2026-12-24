use super::*;
pub(super) struct CommitContext {
    pub(super) visible_activity: bool,
    pub(super) turn_started_at: Instant,
    pub(super) now_str: String,
    pub(super) wake_report_read_degraded: bool,
    pub(super) trace_generation: Option<String>,
    pub(super) prior_work_trace: Option<WorkReplyTrace>,
    pub(super) coord_active: bool,
    pub(super) input_ids: Vec<String>,
    pub(super) coordination_event_ids: Vec<String>,
}
pub(super) struct TurnScope<'a> {
    pub(super) opts: &'a RunTurnOptions<'a>,
    pub(super) model: &'a NativeModel,
    pub(super) cancel: &'a CancellationToken,
    pub(super) turn_id: &'a str,
    pub(super) turn_state: Arc<Mutex<TurnExecutionState>>,
    pub(super) isolated: Option<&'a IsolatedBotContext>,
    pub(super) thread: Option<&'a str>,
    pub(super) logical: Option<logical::LogicalTurn>,
    pub(super) work_id: String,
    pub(super) provider_scope: &'a str,
    pub(super) now_ms: i64,
    pub(super) conv_store: &'a ConversationStore,
    pub(super) current_input_anchors: &'a [String],
    pub(super) frozen_runtime: &'a Option<peer_protocol::runtime_harness::RuntimeFrozenIdentity>,
    pub(super) matter_context: &'a Option<Value>,
    pub(super) trial_guard: TrialGuard<'a>,
    pub(super) is_preempted: &'a (dyn Fn() -> bool + Sync),
    pub(super) yield_count: u64,
    pub(super) memory_epoch: u64,
    pub(super) resumed_from: Option<String>,
}
pub(super) struct TurnResult<'a> {
    pub(super) final_end: TurnEndKind,
    pub(super) failure_ctx: TurnFailureCtx<'a>,
    pub(super) observed_projects: bool,
    pub(super) rounds_record: Vec<Value>,
    pub(super) public_updates: Vec<Value>,
    pub(super) opening: Option<String>,
    pub(super) cooperative_yield: bool,
    pub(super) public_update_chars: usize,
    pub(super) accounting: RuntimeUsageAccounting,
    pub(super) model_trace: ModelTrace,
    pub(super) total_tool_calls: usize,
    pub(super) evidenced_results: Vec<String>,
    pub(super) question: Option<Value>,
    pub(super) provider_checkpoint: Option<ProviderCheckpoint>,
}
impl ProjectAgentRunner {
    pub(super) async fn commit_native_turn(
        &self,
        scope: TurnScope<'_>,
        commit: CommitContext,
        result: TurnResult<'_>,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let TurnScope {
            opts,
            model,
            cancel,
            turn_id,
            turn_state,
            isolated,
            thread,
            logical,
            work_id,
            provider_scope,
            now_ms,
            conv_store,
            current_input_anchors,
            frozen_runtime,
            matter_context,
            mut trial_guard,
            is_preempted,
            yield_count,
            memory_epoch,
            resumed_from,
        } = scope;
        let CommitContext {
            visible_activity,
            turn_started_at,
            now_str,
            wake_report_read_degraded,
            trace_generation,
            prior_work_trace,
            coord_active,
            input_ids,
            coordination_event_ids,
        } = commit;
        let TurnResult {
            mut final_end,
            failure_ctx,
            observed_projects,
            mut rounds_record,
            mut public_updates,
            mut opening,
            cooperative_yield,
            mut public_update_chars,
            accounting,
            model_trace,
            total_tool_calls,
            evidenced_results,
            question,
            provider_checkpoint,
        } = result;
        if WAKE_DEADLINE
            .try_with(|deadline| deadline.timed_out())
            .unwrap_or(false)
            && turn_state
                .lock()
                .is_ok_and(|state| state.reply_committed_id.is_none())
        {
            let receipt = CancellationToken::new();
            final_end = self.record_turn_failure_with_detail(
                &failure_ctx,
                "WAKE_TIMEOUT",
                Some("后台唤醒回合达到墙钟时限，已停止执行。"),
                None,
                None,
                &receipt,
            );
        }

        if observed_projects {
            // Keep the committed user reply, but clear derived process text
            // and all run continuation material before any durable write.
            rounds_record
                .iter_mut()
                .for_each(|round| round["text"] = Value::Null);
            public_updates.clear();
            opening = None;
        }
        let live_partial = self
            .activity_for(opts.workspace_id)
            .map(|a| a.reply_text.trim().to_owned())
            .unwrap_or_default();
        let snapshot = turn_state.lock().map(|s| s.clone()).unwrap_or_default();
        if let Some(msg_id) = snapshot.reply_committed_id {
            final_end = TurnEndKind::ReplyCommitted {
                message_id: msg_id.clone(),
            };
            if visible_activity {
                if non_chat_delivery(&msg_id) {
                    self.dispose_activity(opts.workspace_id);
                } else {
                    self.set_activity_phase(opts.workspace_id, "done", None, true);
                }
            }
        } else if !snapshot.waiting_session_ids.is_empty()
            && !matches!(
                final_end,
                TurnEndKind::UserStopped
                    | TurnEndKind::Preempted
                    | TurnEndKind::Failed { .. }
                    | TurnEndKind::CircuitOpen
            )
        {
            let waiting_ids = snapshot.waiting_session_ids;
            if visible_activity {
                if public_updates.is_empty() {
                    let waiting_title = self
                        .supervisor
                        .list_sessions(opts.workspace_id)
                        .into_iter()
                        .find(|s| waiting_ids.contains(&s.session_id))
                        .map(|s| s.title);
                    let wait_at = now_iso();
                    self.update_activity(opts.workspace_id, |act| {
                        act.phase = "tool".to_owned();
                        let mut seg = json!({
                            "kind": "tool",
                            "id": format!("wait-{turn_id}"),
                            "name": "wait_for_sessions",
                            "status": "running",
                            "startedAt": wait_at,
                        });
                        if let Some(title) = waiting_title.as_deref().filter(|t| !t.is_empty()) {
                            seg["summary"] = json!(title);
                        }
                        act.segments = vec![seg];
                        act.finished_at = None;
                    });
                } else {
                    self.set_activity_phase(opts.workspace_id, "done", None, true);
                }
            }
            final_end = TurnEndKind::AwaitingChildren {
                session_ids: waiting_ids,
            };
        } else {
            if cancel.is_cancelled() && matches!(final_end, TurnEndKind::Yielded) {
                final_end = if is_preempted() {
                    TurnEndKind::Preempted
                } else {
                    TurnEndKind::UserStopped
                };
            } else if opts.kind == "user"
                && matches!(final_end, TurnEndKind::Yielded)
                && !cooperative_yield
            {
                // Synthesis may return neither a reply nor a terminal state.
                // Do not let that look like another schedulable yield.
                final_end = self.record_turn_failure(&failure_ctx, "empty_model_response", cancel);
            }
            if cooperative_yield && matches!(final_end, TurnEndKind::Yielded) {
                if let Some(text) = opening {
                    push_public_update(&mut public_updates, &mut public_update_chars, &text);
                }
                // Once the slice yields, its public opening and Trace text
                // belong to the durable process read, not the next live draft.
                self.update_activity(opts.workspace_id, |act| {
                    act.phase = "thinking".into();
                    act.reply_text.clear();
                    reply_trace::clear_model_text(&mut act.model_spans);
                });
            } else {
                let phase = match final_end {
                    TurnEndKind::UserStopped => "stopped",
                    TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen => "error",
                    _ => "done",
                };
                if visible_activity {
                    if matches!(
                        final_end,
                        TurnEndKind::QuietSettled { .. } | TurnEndKind::Preempted
                    ) || matches!(final_end, TurnEndKind::Yielded) && public_updates.is_empty()
                    {
                        self.dispose_activity(opts.workspace_id);
                    } else {
                        self.set_activity_phase(opts.workspace_id, phase, None, true);
                    }
                }
            }
        }
        if !visible_activity {
            let status = match final_end {
                TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen => "error",
                _ => "idle",
            };
            self.set_status_only(opts.workspace_id, status);
        }

        match &final_end {
            TurnEndKind::UserStopped | TurnEndKind::Preempted => {
                if trial_guard.active {
                    trial_guard.active = false;
                    let _ = self
                        .breaker_store
                        .abandon_trial(opts.workspace_id, Some(provider_scope));
                }
            }
            TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen => {
                trial_guard.active = false;
            }
            _ => {
                trial_guard.active = false;
                let _ = self
                    .breaker_store
                    .record_success(opts.workspace_id, Some(provider_scope));
            }
        }

        // The immutable source remains available even after conversation deletion.
        let usage_snapshot = accounting.snapshot();
        let turn_usage = usage_snapshot.turn_total;
        let mut usage_ready = None;
        let mut usage_write_error = None;
        if accounting.has_known_usage() {
            let model_provider_id =
                if opts.worker_model_selection["modelId"].as_str() == Some(model.model_id()) {
                    opts.worker_model_selection["modelProviderId"]
                        .as_str()
                        .map(str::to_owned)
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    if model.provider_id() == model.provider() {
                        format!("{}::{}", model.provider(), model.model_id())
                    } else {
                        model.provider_id().to_owned()
                    }
                });
            let mut attribution = json!({
                "id": format!("bot_turn_{turn_id}"),
                "streamId": turn_id,
                "role": "project_agent",
                "workspaceId": opts.workspace_id,
                "model": model.model_id(),
                "providerName": model.provider(),
                "modelProviderId": model_provider_id,
            });
            if let Some(identity) = frozen_runtime {
                identity.attribute(
                    &mut attribution,
                    opts.workspace_id,
                    matter_context.as_ref().and_then(|m| m["matterId"].as_str()),
                );
            }
            match conv_store.finish_runtime_usage(opts.conversation_id, &turn_usage, &attribution) {
                Ok(receipt) => usage_ready = Some(receipt["keyHash"].clone()),
                Err(error) => usage_write_error = Some(error.code()),
            }
        }

        // Persist durable hidden agent_turn process record for diagnostics and replay.
        let finished_at = now_iso();
        if logical.is_none() && matches!(final_end, TurnEndKind::UserStopped) && !observed_projects
        {
            let raw_partial = if !live_partial.is_empty() {
                live_partial
            } else {
                public_updates
                    .last()
                    .and_then(|u| u["text"].as_str())
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            };
            let partial_reply = strip_literal_tool_call_blocks(&raw_partial);
            let preview: String = partial_reply.chars().take(200).collect();
            let content = if preview.is_empty() {
                "已停止当前回复".to_owned()
            } else {
                format!("已停止当前回复（保留片段）：{preview}")
            };
            let mut card_msg = json!({
                "id": format!("{turn_id}-stopped"),
                "role": "assistant",
                "kind": "system_card",
                "card": "agent_stopped",
                "turnId": turn_id,
                "replyTo": current_input_anchors,
                "content": content,
                "actions": ["retry"],
                "cards": [{
                    "cardId": format!("card:agent_stopped:{turn_id}"),
                    "kind": "agent_stopped",
                    "content": content,
                    "actions": [{
                        "id": "retry",
                        "channel": "project-agent:retry",
                        "payload": {
                            "workspaceId": opts.workspace_id,
                            "turnId": turn_id,
                        }
                    }]
                }],
                "createdAt": finished_at,
            });
            if !partial_reply.is_empty() {
                card_msg["partialReply"] = json!(partial_reply);
            }
            let _ = conv_store.append_message_idempotent(
                opts.conversation_id,
                &card_msg,
                &finished_at,
                None,
            );
        }
        let finished_ms = parse_iso_ms(&finished_at).unwrap_or(now_ms);
        let duration_ms = finished_ms.saturating_sub(now_ms).max(0);
        let outcome_label = match &final_end {
            TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen => "error",
            TurnEndKind::Preempted => "preempted",
            TurnEndKind::UserStopped => "stopped",
            TurnEndKind::Yielded
                if cooperative_yield || (opts.kind == "wake" && logical.is_some()) =>
            {
                "yielded"
            }
            _ => "done",
        };
        let quiet_summary = (matches!(&final_end, TurnEndKind::QuietSettled { .. })
            || matches!(&final_end,TurnEndKind::ReplyCommitted{message_id} if non_chat_delivery(message_id)))
        .then(|| {
            crate::quiet_feed::summarize(
                &rounds_record,
                turn_started_at.elapsed().as_millis() as u64,
            )
        });
        let trace_summary = reply_trace::totals(&model_trace, &rounds_record, duration_ms);
        let mut diagnostic_timing = json!({
            "startedAt": now_str,
            "finishedAt": finished_at,
            "durationMs": duration_ms,
            "outcome": outcome_label,
            "completedForPresence": matches!(final_end, TurnEndKind::ReplyCommitted { .. })
                && !cancel.is_cancelled()
                && rounds_record.iter().flat_map(|round| round["toolCalls"].as_array().into_iter().flatten())
                    .all(|call| call["effectStatus"].as_str().is_none_or(|status| status == "success")
                        && call["dispatchOutcome"].as_str().is_none_or(|outcome| outcome != "unknown")) ,
            "wakeReportReadDegraded": wake_report_read_degraded,
        });
        let coordination_sources: Vec<_> = opts
            .wake_events
            .iter()
            .filter(|event| event["coordinationWakeId"].is_string())
            .filter_map(wake_event_session_id)
            .collect();
        if !coordination_sources.is_empty() {
            diagnostic_timing["coordinationSessionIds"] = json!(coordination_sources);
        }
        if !model_trace.spans.is_empty() {
            diagnostic_timing["modelSpans"] = json!(model_trace.spans);
        }
        let trace_offloaded = logical.is_none()
            && self
                .supervisor
                .persist_coordination_trace(opts.workspace_id, trace_generation.as_deref(), || {
                    write_agent_turn_trace(
                        &self.data_home,
                        opts.workspace_id,
                        turn_id,
                        &rounds_record,
                        &public_updates,
                        &diagnostic_timing,
                        provider_checkpoint
                            .as_ref()
                            .filter(|_| matches!(outcome_label, "stopped" | "error" | "yielded")),
                    )
                })
                .unwrap_or_else(|| {
                    rounds_record.clear();
                    public_updates.clear();
                    false
                });
        if !trace_offloaded && !coordination_sources.is_empty() {
            rounds_record.clear();
            public_updates.clear();
        }
        if outcome_label == "yielded" && !trace_offloaded && logical.is_none() {
            final_end =
                self.record_turn_failure(&failure_ctx, "yield_checkpoint_write_failed", cancel);
            diagnostic_timing["outcome"] =
                json!(if matches!(final_end, TurnEndKind::UserStopped) {
                    "stopped"
                } else {
                    "error"
                });
            self.set_activity_phase(
                opts.workspace_id,
                if cancel.is_cancelled() {
                    "stopped"
                } else {
                    "error"
                },
                Some(""),
                true,
            );
        }
        let mut completed_tools_summary = Vec::new();
        if trace_offloaded && matches!(outcome_label, "stopped" | "error") {
            for round in &rounds_record {
                for tc in round["toolCalls"].as_array().into_iter().flatten() {
                    if completed_tools_summary.len() >= 16 {
                        break;
                    }
                    let name = tc["name"].as_str().unwrap_or("");
                    if name.is_empty() {
                        continue;
                    }
                    let ok = tc["result"]["ok"] != false
                        && tc["result"].get("error").is_none_or(Value::is_null);
                    completed_tools_summary.push(json!({
                        "name": name,
                        "ok": ok,
                        "summary": tool_continuity_summary(&tc["result"], ok),
                    }));
                }
            }
        }
        if trace_offloaded && let Some(timing) = diagnostic_timing.as_object_mut() {
            timing.remove("modelSpans");
        }
        let mut meta = json!({
            "workId": work_id,
            "traceSummary": trace_summary,
            "diagnosticTiming": diagnostic_timing,
            "runtimeIdentity": frozen_runtime,
        });
        // Freeze only display facts for this turn, never request breakdowns or credentials.
        if logical.is_some() {
            if frozen_runtime.as_ref().is_some_and(|r| {
                r.run_runtime_kind == peer_protocol::runtime_harness::RuntimeKind::Peer
            }) {
                meta["modelId"] = json!(model.model_id());
            }
            if accounting.has_known_usage() {
                meta["usage"] = reply_usage::summary(&turn_usage);
                if let Some(request) = usage_snapshot
                    .last_request
                    .filter(|r| r.request_purpose == UsagePurpose::Agent)
                {
                    meta["runtimeContextUsage"] = json!(ContextWindow {
                        used: request.amounts.total_tokens,
                        size: model.context_window()
                    });
                }
            }
        }
        if let Some(prior) = prior_work_trace.as_ref() {
            meta["workTrace"] = json!(reply_trace::settle_work_slice(
                Some(prior),
                trace_summary,
                &now_str,
                &finished_at,
                prior.previous_turn_id.clone(),
            ));
        }
        if outcome_label == "yielded" {
            meta["yieldCount"] = json!(yield_count + 1);
        }
        if let Some(previous) = resumed_from {
            meta["providerCheckpointResumedFrom"] = json!(previous);
        }
        if !completed_tools_summary.is_empty() {
            meta["completedToolsSummary"] = json!(completed_tools_summary);
        }
        if let Some(hash) = usage_ready {
            meta["usageReady"] = json!({"keyHash":hash,"status":"pending"});
        }
        if let Some(code) = usage_write_error {
            meta["usageSettlementError"] = json!(code);
        }
        if thread.is_none()
            && opts.kind == "wake"
            && !cancel.is_cancelled()
            && matches!(
                final_end,
                TurnEndKind::ReplyCommitted { .. }
                    | TurnEndKind::QuietSettled { .. }
                    | TurnEndKind::AwaitingChildren { .. }
            )
        {
            let markers: Vec<_> = opts
                .wake_events
                .iter()
                .filter(|e| e["botWaitId"].is_string())
                .filter_map(|e| e["eventId"].as_str())
                .collect();
            if !markers.is_empty() {
                meta["wakeEventIds"] = json!(markers);
            }
        }
        let mut agent_turn_msg = json!({
            "id": turn_id,
            "role": "assistant",
            "kind": "agent_turn",
            "turnId": turn_id,
            "turnKind": opts.kind,
            "userInputs": current_input_anchors,
            "replyTo": current_input_anchors,
            "content": "",
            "createdAt": finished_at,
            "meta": meta,
        });
        if let Some(summary) = quiet_summary {
            crate::quiet_feed::attach_summary(
                &mut agent_turn_msg,
                summary,
                opts.wake_events,
                isolated
                    .map(|ctx| ctx.bus_delivery_ids.as_slice())
                    .unwrap_or_default(),
                isolated.is_some_and(|ctx| ctx.background),
            );
        }
        if trace_offloaded {
            agent_turn_msg["traceRef"] = json!(turn_id);
        } else {
            agent_turn_msg["rounds"] = json!(rounds_record);
            agent_turn_msg["publicUpdates"] = json!(public_updates);
        }
        // A durable transcript append can block the foreground reactor while it
        // flushes to disk, delaying the model connection's cancellation cleanup.
        let recorded = if let Some(t) = &logical {
            let interrupted = opts.kind == "user"
                && matches!(&final_end,TurnEndKind::Failed{code} if code=="model_stream_incomplete");
            if interrupted
                || (matches!(opts.kind, "wake" | "user")
                    && t.model_rejected.load(Ordering::Acquire))
            {
                agent_turn_msg["meta"][if interrupted {
                    "streamInterrupted"
                } else {
                    "modelRejected"
                }] = json!(true);
                if let Some(checkpoint) = provider_checkpoint.as_ref()
                    && checkpoint.canonical_messages().is_some()
                    && serde_json::to_vec(checkpoint)
                        .is_ok_and(|bytes| bytes.len() as u64 <= provider_checkpoint::MAX_BYTES)
                    && agent_turn_msg["rounds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|r| r["toolCalls"].as_array().into_iter().flatten())
                        .all(|c| {
                            matches!(
                                c["capabilityId"].as_str(),
                                Some("local.delegation.get_session" | "local.file.read")
                            ) && c["dispatchOutcome"] != "unknown"
                        })
                {
                    agent_turn_msg["providerCheckpoint"] = json!(checkpoint);
                }
            }
            if cooperative_yield && outcome_label == "yielded" {
                agent_turn_msg["providerCheckpoint"] = json!(provider_checkpoint);
            }
            if matches!(final_end, TurnEndKind::UserStopped) {
                agent_turn_msg["meta"]["userStopped"] = json!(true);
                agent_turn_msg["meta"]["stoppedRoute"] = json!(model.checkpoint_route());
            }
            if let TurnEndKind::AwaitingChildren { session_ids } = &final_end {
                agent_turn_msg["meta"]["waitingChildren"] = json!(session_ids);
            }
            t.private(&agent_turn_msg)?;
            true
        } else {
            let home = self.data_home.clone();
            let conversation = opts.conversation_id.to_owned();
            let at = finished_at.clone();
            tokio::task::spawn_blocking(move || {
                let store = ConversationStore::new(&home);
                store
                    .append_message_idempotent(&conversation, &agent_turn_msg, &at, None)
                    .is_ok()
            })
            .await
            .unwrap_or(false)
        };
        if matches!(final_end, TurnEndKind::Yielded) && cooperative_yield && !recorded {
            final_end = self.record_turn_failure(&failure_ctx, "yield_record_write_failed", cancel);
            self.set_activity_phase(
                opts.workspace_id,
                if cancel.is_cancelled() {
                    "stopped"
                } else {
                    "error"
                },
                Some(""),
                true,
            );
        }

        if coord_active {
            let end_state =
                match &final_end {
                    TurnEndKind::QuietSettled { .. }
                        if self.supervisor.list_sessions(opts.workspace_id).iter().any(
                            |session| {
                                matches!(
                                    session.status.as_str(),
                                    "queued"
                                        | "starting"
                                        | "running"
                                        | "paused"
                                        | "waiting_user"
                                        | "waiting_agent"
                                )
                            },
                        ) =>
                    {
                        "waiting_children"
                    }
                    TurnEndKind::ReplyCommitted { .. } | TurnEndKind::QuietSettled { .. } => {
                        "delivered"
                    }
                    TurnEndKind::AwaitingChildren { .. } => "waiting_children",
                    TurnEndKind::UserStopped => "stopped",
                    TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen => "blocked",
                    TurnEndKind::Yielded | TurnEndKind::Preempted => "runnable",
                };
            let coordination = Arc::clone(&self.coordination);
            let workspace = opts.workspace_id.to_owned();
            let conversation = opts.conversation_id.to_owned();
            let spawned_sessions = snapshot.spawned_session_ids.clone();
            let _ = tokio::task::spawn_blocking(move || {
                coordination.ensure_work(
                    &workspace,
                    &work_id,
                    &conversation,
                    &input_ids,
                    &spawned_sessions,
                    end_state,
                )
            })
            .await;
        }

        if thread.is_none()
            && isolated.is_none()
            && !observed_projects
            && !matches!(
                final_end,
                TurnEndKind::Failed { .. }
                    | TurnEndKind::CircuitOpen
                    | TurnEndKind::UserStopped
                    | TurnEndKind::Preempted
            )
        {
            let curator = crate::MemoryCurator::new(&self.data_home);
            curator.record_turn_sources(
                opts.workspace_id,
                opts.user_inputs,
                opts.wake_events,
                memory_epoch,
                &finished_at,
                opts.conversation_id,
            );
        }

        let delivery_commit_failed = opts.kind == "user"
            && matches!(final_end, TurnEndKind::Failed { .. })
            && (!recorded || failure_ctx.failure_card_write_failed.load(Ordering::SeqCst));
        let failure_hold = failure_ctx.failure_hold.into_inner().unwrap_or_default();
        let failure_card_in_thread = failure_ctx.failure_card_in_thread.load(Ordering::SeqCst);
        let halt_foreground = failure_ctx.halt_foreground.load(Ordering::Relaxed);
        Ok(AgentTurnOutcome {
            turn_id: turn_id.to_owned(),
            end: final_end,
            spawned_session_ids: snapshot.spawned_session_ids,
            messaged_session_ids: snapshot.messaged_session_ids,
            coordination_event_ids,
            matter_changes: snapshot.matter_changes,
            tool_calls: total_tool_calls,
            evidenced_results,
            question,
            failure_card_in_thread,
            delivery_commit_failed,
            failure_hold,
            halt_foreground,
        })
    }
}
