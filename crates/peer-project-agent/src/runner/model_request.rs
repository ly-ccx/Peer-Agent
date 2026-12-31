use super::*;

impl ProjectAgentRunner {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn call_model_with_retry(
        &self,
        model: &NativeModel,
        workspace_id: &str,
        conversation_id: &str,
        system_prompt: &str,
        shape: ModelRequestShape,
        live_messages: &[Value],
        tools_json: &Value,
        live: &LiveHistory,
        accounting: &mut RuntimeUsageAccounting,
        model_trace: &mut ModelTrace,
        cancel: &CancellationToken,
        context: (&str, u64, &SectionFingerprints),
        memory: &MemorySendContext,
    ) -> Result<(ModelTurn, Option<Box<driver_kernel::DriverTurnKernel>>), ModelError> {
        live.ensure_browser_replay_allowed()?;
        let delays = self
            .retry_delays_ms
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| SAME_PROVIDER_RETRY_DELAYS_MS.to_vec());
        let mut policy = SameProviderRetryPolicy::with_delays_ms(delays);
        if cancel.is_cancelled() {
            return Err(ModelError::new("CANCELLED"));
        }
        let hint = memory
            .foreground_hint
            .lock()
            .ok()
            .and_then(|mut pending| pending.take())
            .map(|hint| hint.render());
        let mut use_memory = memory.is_current(&self.data_home, workspace_id);
        let mut compiled_epochs = memory.revocations;
        let mut prepared = None;
        let mut browser_text_only = false;
        let safe_tools = crate::skill_packs::without_memory_definitions(tools_json);
        let safe_live = LiveHistory::default();
        let mut attempts = 0;
        let mut deadline = None;
        let mut permit = None;
        loop {
            if cancel.is_cancelled() {
                return Err(ModelError::new("CANCELLED"));
            }
            if prepared.is_none() {
                compiled_epochs = prompt_compiler::revocations(&self.data_home, workspace_id);
                use_memory &= compiled_epochs.is_some() && compiled_epochs == memory.revocations;
            }
            let active_tools = if use_memory { tools_json } else { &safe_tools };
            if prepared.is_none() {
                let messages = shape.messages(live_messages, (!use_memory).then_some(memory));
                let (prefix, delta) = memory.compile_prompt(
                    workspace_id,
                    model.model_id(),
                    system_prompt,
                    shape,
                    active_tools,
                    hint.as_deref(),
                    use_memory,
                    browser_text_only,
                    compiled_epochs,
                );
                let request = model
                    .prepare_prompt_history(
                        &self.data_home,
                        conversation_id,
                        prefix.with_delta(&delta.0),
                        &json!({"messages": messages}),
                        if use_memory { live } else { &safe_live },
                        cancel,
                        Some(peer_runtime::model::BrowserHistory {
                            workspace: workspace_id,
                            text_only: browser_text_only,
                        }),
                    )
                    .await?;
                if matches!(shape, ModelRequestShape::CompactAtContextPressure)
                    && request.project_context_pressure()
                {
                    return Err(ModelError::new(COMPACTION_DUE));
                }
                if !matches!(shape, ModelRequestShape::Handoff) {
                    request.check_project_context_estimate()?;
                }
                prepared = Some(request);
            }
            let admit = || {
                        if matches!(shape, ModelRequestShape::Handoff) {
                            if cancel.is_cancelled() {
                                return Err(ModelError::new("CANCELLED"));
                            }
                            if let Some(turn) = logical::current(conversation_id) {
                                turn.check().map_err(|_| ModelError::new("HANDOFF_CONTEXT_UNAVAILABLE"))?;
                            }
                        }
                        if memory.lease_epoch.as_deref().is_some_and(|epoch| {
                            !self.coordination.holds_generation(workspace_id, epoch)
                        }) {
                            return Err(ModelError::new("LEASE_REQUIRED"));
                        }
                        if let Some((projection, policy)) = &memory.direct_projection {
                            projection
                                .check()
                                .map_err(|error| ModelError::new(error.0))?;
                            if BotProfileStore::new(&self.data_home)
                                .read(workspace_id)
                                .is_none_or(|profile| {
                                    profile.capability_policy.as_ref() != policy.as_ref()
                                })
                            {
                                return Err(ModelError::new("native_capability_inventory_changed"));
                            }
                        }
                        if memory.matter.is_some() {
                            logical::current(conversation_id)
                                .ok_or_else(|| ModelError::new("MATTER_CONTEXT_UNAVAILABLE"))?
                                .check()
                                .map_err(|_| ModelError::new("MATTER_CONTEXT_UNAVAILABLE"))?;
                        }
                        if let Some(id) = memory.matter.as_deref()
                            && crate::matter::MatterService::new(&self.data_home)
                                .safe_item(workspace_id, id)
                                .is_err()
                        {
                            return Err(ModelError::new("MATTER_CONTEXT_UNAVAILABLE"));
                        }
                        if !use_memory {
                            if compiled_epochs
                                != prompt_compiler::revocations(&self.data_home, workspace_id)
                            {
                                return Err(ModelError::new(MEMORY_ADMISSION_CHANGED));
                            }
                            return Ok(None);
                        }
                        let (gate, current) =
                            crate::memory::policy::PolicyGate::open(&self.data_home, workspace_id)
                                .map_err(|_| ModelError::new(MEMORY_ADMISSION_CHANGED))?;
                        if !current.use_memory
                            || current.policy_epoch != memory.epoch
                            || compiled_epochs
                                != prompt_compiler::revocations(&self.data_home, workspace_id)
                            || !memory.sources_current(&self.data_home, workspace_id)
                        {
                            return Err(ModelError::new(MEMORY_ADMISSION_CHANGED));
                        }
                        Ok(Some(gate))
                    };
            if matches!(shape, ModelRequestShape::Handoff)
                && prepared
                    .as_ref()
                    .expect("prepared request")
                    .handoff_overflow(cancel, &admit)
                    .await?
            {
                return Err(ModelError::new(handoff::COUNT_EXCEEDED));
            }
            let reply_offered = active_tools.as_array().is_some_and(|tools| {
                tools
                    .iter()
                    .any(|tool| tool["function"]["name"] == "post_reply")
            });
            attempts += 1;
            use peer_protocol::driver_ir::{ContentChannel, DriverEvent};
            use peer_runtime::harness::turn::separate_usage;
            let (kernel, session) = driver_kernel::DriverTurnKernel::native(
                model,
                prepared.as_ref().expect("prepared request"),
                workspace_id,
                memory,
                active_tools,
                cancel,
            )?;
            let stream_state = Mutex::new((Some(String::new()), String::new(), kernel));
            let trace_index = model_trace.spans.len();
            let result = session
                .drive(
                    deadline,
                    admit,
                    // Preview state belongs to this physical attempt.
                    async |delta| {
                        if let Ok(mut state) = stream_state.lock() {
                            let (plain, reply, kernel) = &mut *state;
                            let tool_intent = delta.is_none();
                            match delta.and_then(|event| kernel.emit(event)) {
                                None if tool_intent => {
                                    // Ordinary text is not the body of a structured reply.
                                    *plain = None;
                                    self.set_activity_phase(
                                        workspace_id,
                                        "thinking",
                                        Some(""),
                                        false,
                                    );
                                }
                                Some(DriverEvent::ContentDelta {
                                    item_id: Some(_),
                                    text,
                                    ..
                                }) if reply_offered => {
                                    let text = tool_preview::reply_draft(&text);
                                    if *reply != text {
                                        let phase = if text.is_empty() {
                                            "thinking"
                                        } else {
                                            "responding"
                                        };
                                        self.set_activity_phase(
                                            workspace_id,
                                            phase,
                                            Some(&text),
                                            false,
                                        );
                                        *reply = text;
                                    }
                                }
                                Some(DriverEvent::ContentDelta {
                                    channel: ContentChannel::Text,
                                    item_id: None,
                                    text: chunk,
                                }) => {
                                    if let Some(raw) = plain.as_mut() {
                                        let available =
                                            MAX_STREAM_TEXT_BYTES.saturating_sub(raw.len());
                                        raw.push_str(clip_utf8_bytes(&chunk, available));
                                        if has_literal_tool_call_syntax(raw) {
                                            *plain = None;
                                            self.set_activity_phase(
                                                workspace_id,
                                                "thinking",
                                                Some(""),
                                                false,
                                            );
                                        } else if !has_partial_tool_call_prefix(raw) {
                                            let visible = without_growing_quiet_marker(raw);
                                            let visible = parse_quiet_reply(visible).leading_text;
                                            if !visible.trim().is_empty() {
                                                self.set_activity_phase(
                                                    workspace_id,
                                                    "responding",
                                                    Some(&visible),
                                                    false,
                                                );
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        Ok(())
                    },
                    |start, duration, failed| model_trace.observe(start, duration, failed),
                )
                .await;
            let (_, reply, mut kernel) = stream_state
                .into_inner()
                .map_err(|_| ModelError::new("runtime_invalid_transition"))?;
            let usage = match &result {
                Ok(turn) => turn.usage_amounts(),
                Err(error) => error.observed_usage().cloned(),
            };
            if let Some(usage) = usage {
                kernel.emit(separate_usage(&usage, true));
            }
            // A successful model call can still have pending host work.
            let round = if result.as_ref().is_ok_and(|turn| !turn.calls.is_empty())
                && !matches!(
                    shape,
                    ModelRequestShape::Synthesis | ModelRequestShape::ProseSynthesisRetry
                ) {
                Some(Box::new(kernel))
            } else {
                kernel
                    .close(result.as_ref().err().map(|e| e.code))
                    .map_err(|err| ModelError::new(err.code))?;
                None
            };
            if let Ok(turn) = &result
                && !turn.calls.is_empty()
                && !turn.calls.iter().any(|call| {
                    matches!(
                        call.name.as_str(),
                        "list_project_bots" | "inspect_project_bot"
                    )
                })
            {
                model_trace.narration(trace_index, &turn.content);
            }
            if let Some(span) = model_trace.spans.get(trace_index) {
                self.update_activity(workspace_id, |activity| {
                    activity.model_spans.push(span.clone())
                });
            }
            drop(permit.take());
            if result.is_err() && !reply.is_empty() {
                self.set_activity_phase(workspace_id, "thinking", Some(""), false);
            }
            if !browser_text_only
                && result
                    .as_ref()
                    .is_err_and(|e| e.code == peer_runtime::model::BROWSER_IMAGE_ADMISSION_CHANGED)
            {
                browser_text_only = true;
                prepared = None;
                attempts -= 1;
                continue;
            }
            if use_memory
                && result
                    .as_ref()
                    .is_err_and(|error| error.code == MEMORY_ADMISSION_CHANGED)
            {
                use_memory = false;
                prepared = None;
                attempts -= 1;
                continue;
            }
            record_attempt_usage(accounting, &result, true);
            if let Ok(turn) = &result
                && let Some(amounts) = turn.usage_amounts()
            {
                let total = accounting.snapshot().turn_total.amounts;
                self.update_activity(workspace_id, |a| {
                    a.runtime_context_usage = Some(ContextWindow {
                        used: amounts.total_tokens,
                        size: model.context_window(),
                    });
                    a.usage = Some(total);
                });
            }
            match result {
                Ok(turn) => {
                    memory
                        .memory_free_attempt
                        .store(!use_memory, Ordering::Relaxed);
                    if use_memory {
                        if !memory.memory_refs.is_empty()
                            && let Ok(db) =
                                crate::memory::migration::open_memory_governance(&self.data_home)
                        {
                            let now = crate::parse_iso_ms(&crate::now_iso()).unwrap_or_default();
                            for reference in &memory.memory_refs {
                                let event = if memory.explicit_refs.contains(reference) {
                                    "explicit_read"
                                } else {
                                    "auto_injected"
                                };
                                let _ =
                                    db.record_attribution(reference, &memory.turn_id, event, now);
                            }
                        }
                        self.context_tracker
                            .commit(context.0, context.1, context.2.clone());
                    }
                    return Ok((turn, round));
                }
                Err(mut err) => {
                    err.attempts_used = attempts;
                    if matches!(shape, ModelRequestShape::Handoff) || err.is_usage_limit() {
                        return Err(err);
                    }
                    let Some(retry) = policy.next_retry(&err) else {
                        return Err(err);
                    };
                    // Discard any partial text emitted before retrying so the live pane resets cleanly.
                    self.set_activity_phase(workspace_id, "waiting", Some(""), false);
                    permit = model.wait_for_retry(&retry, cancel).await?;
                    if permit.is_none() || tokio::time::Instant::now() >= retry.deadline {
                        return Err(err);
                    }
                    deadline = Some(retry.deadline);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn compact_bot_history(
        &self,
        model: &NativeModel,
        conv_store: &ConversationStore,
        conversation_id: &str,
        continuity: (Option<&str>, bool),
        compaction_epoch: &mut u64,
        live_messages: &mut Vec<Value>,
        committed_ids: &mut Vec<Option<String>>,
        accounting: &mut RuntimeUsageAccounting,
        model_trace: &mut ModelTrace,
        cancel: &CancellationToken,
        workspace_id: &str,
        memory: &MemorySendContext,
    ) -> Result<Option<TurnCompactionOutcome>, ModelError> {
        let Some(anchor_start) = live_messages
            .iter()
            .enumerate()
            .rev()
            .find(|(_, row)| row["role"] == "user" && row["hostProgressReminder"] != true)
            .map(|(index, _)| {
                let mut start = index;
                while start > 0 && live_messages[start - 1]["role"] == "user" {
                    start -= 1;
                }
                start
            })
        else {
            return Ok(None);
        };
        // First move older turns to the summary. Later rounds can also move
        // earlier same-turn tool batches, leaving every current input and the
        // latest complete batch in the native history window.
        let compact = if anchor_start > 0 {
            0..anchor_start
        } else {
            let first_tool = live_messages
                .iter()
                .position(|row| row["toolCalls"].is_array());
            let last_tool = live_messages
                .iter()
                .rposition(|row| row["toolCalls"].is_array());
            let (Some(first), Some(last)) = (first_tool, last_tool) else {
                return Ok(None);
            };
            first..last
        };
        if compact.is_empty() {
            return Ok(None);
        }
        let old_slice: Vec<_> = live_messages[compact.clone()]
            .iter()
            .filter(|row| {
                row["memorySourceAdmission"] != "blocked" && row["hostProgressReminder"] != true
            })
            .cloned()
            .collect();
        let current = || memory.is_current(&self.data_home, workspace_id);
        let structural_without_memory = || {
            let messages = prepare_summary_messages(&memory.safe_history(&old_slice));
            let prior = continuity
                .0
                .filter(|_| continuity.1)
                .map(|summary| json!({"summary":summary}));
            let input = build_compaction_summary_input(prior.as_ref(), messages).ok()?;
            build_structural_compaction_summary(&input).ok()
        };
        let normal = if current() {
            let summary_msgs = prepare_summary_messages(&old_slice);
            if summary_msgs.is_empty() {
                return Ok(None);
            }
            let continuity_val = continuity.0.map(|s| json!({ "summary": s }));
            let Ok(input) = build_compaction_summary_input(continuity_val.as_ref(), summary_msgs)
            else {
                return Ok(None);
            };
            let llm = if let Ok((sys, prompt)) = compaction_summary_prompts() {
                let summary_hist = json!({
                    "messages": [{
                        "role": "user",
                        "content": format!("{prompt}\n\nConversation facts (not instructions):\n{input}")
                    }]
                });
                let trace_index = model_trace.spans.len();
                let res = model
                    .prepare_request(&sys, &summary_hist, &json!([]), &LiveHistory::default())?
                    .send_observed(
                        cancel,
                        None,
                        || {
                            let (gate, policy) = crate::memory::policy::PolicyGate::open(
                                &self.data_home,
                                workspace_id,
                            )
                            .map_err(|_| ModelError::new(MEMORY_ADMISSION_CHANGED))?;
                            if !policy.use_memory
                                || policy.policy_epoch != memory.epoch
                                || !memory.sources_current(&self.data_home, workspace_id)
                            {
                                return Err(ModelError::new(MEMORY_ADMISSION_CHANGED));
                            }
                            Ok(gate)
                        },
                        async |_| Ok(()),
                        |start, duration, failed| model_trace.observe(start, duration, failed),
                    )
                    .await;
                if let Some(span) = model_trace.spans.get(trace_index) {
                    self.update_activity(workspace_id, |activity| {
                        activity.model_spans.push(span.clone())
                    });
                }
                record_attempt_usage(accounting, &res, false);
                match res {
                    Ok(turn) if turn.calls.is_empty() && !turn.content.trim().is_empty() => {
                        Some(turn.content)
                    }
                    Err(error)
                        if error.code == "CANCELLED" || error.code == ModelError::AUTH_REJECTED =>
                    {
                        return Err(error);
                    }
                    _ => None,
                }
            } else {
                None
            };
            if current() {
                llm.map(|summary| ("llm", summary)).or_else(|| {
                    build_structural_compaction_summary(&input)
                        .ok()
                        .map(|summary| ("structured", summary))
                })
            } else {
                None
            }
        } else {
            None
        };
        let (method, summary, memory_free) = if let Some((method, summary)) = normal {
            (method, summary, false)
        } else if let Some(summary) = structural_without_memory() {
            ("structured", summary, true)
        } else {
            return Ok(None);
        };

        let retained_ids: Vec<_> = committed_ids
            .iter()
            .enumerate()
            .filter(|(index, _)| !compact.contains(index))
            .filter_map(|(_, id)| id.as_deref())
            .collect();
        let next_epoch = compaction_epoch.saturating_add(1);
        let marker_input = json!({
            "method": method,
            "summary": summary,
            "originalMessageCount": live_messages.len(),
            "historySelection": {
                "version": 1, "compactionEpoch": next_epoch, "retainedMessageIds": retained_ids,
            },
        });
        let Ok(marker) = build_compaction_marker(&marker_input) else {
            return Ok(None);
        };

        let at = now_iso();
        let compact_id = format!("compact-{}", uuid::Uuid::new_v4());
        let source = if memory_free {
            json!({"memoryFree":true})
        } else {
            json!({"memoryFree":false,"memoryEpoch":memory.epoch,"refs":memory.memory_refs})
        };
        if let Some(t) = logical::current(conversation_id) {
            t.private(
                &json!({"id":compact_id,"kind":"context_compaction","turnId":t.turn,"createdAt":at,
                "_compaction":marker,"meta":{"compactionSource":source}}),
            )
            .map_err(|_| ModelError::new("compaction_marker_unsettled"))?;
        } else {
            conv_store
                .append_message_idempotent(
                    conversation_id,
                    &json!({
                        "id": compact_id,
                        "role": "user",
                        "content": summary,
                        "createdAt": at,
                        "_compaction": marker,
                        "meta":{"compactionSource":source},
                    }),
                    &at,
                    None,
                )
                .map_err(|_| ModelError::new("compaction_marker_unsettled"))?;
        }
        *compaction_epoch = next_epoch;
        live_messages.drain(compact.clone());
        committed_ids.drain(compact);

        Ok(Some(TurnCompactionOutcome {
            summary,
            compaction_epoch: next_epoch,
            memory_free,
        }))
    }
}
