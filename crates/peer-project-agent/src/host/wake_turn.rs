use super::*;

impl NativeProjectHost {
    pub(super) fn has_runnable_input(&self, workspace_id: &str) -> Result<bool, ProjectError> {
        let Some(p) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
        else {
            return Ok(false);
        };
        let fg = foreground::Foreground::open(self, &p)?;
        Ok(fg
            .kernel
            .queued_foreground(workspace_id, &fg.bot, &fg.logical)
            .map_err(foreground::error)?
            .is_some())
    }

    pub fn has_pending_wake_work(&self, workspace_id: &str) -> bool {
        self.has_pending_foreground_work(workspace_id)
            || MatterService::new(&self.data_home).has_work(workspace_id)
    }

    /// A maintenance-only pass must still advance due timers and eligible
    /// workers. Do not claim a new inbox batch here: it needs normal admission.
    pub fn advance_background_work(
        &self,
        workspace_id: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, ProjectError> {
        let Some(epoch) = self.lease_epoch(workspace_id) else {
            return Ok(Vec::new());
        };
        let may_run = || {
            !cancel.is_cancelled()
                && !self.takeover_requested(workspace_id)
                && self.holds_lease_generation(workspace_id, &epoch)
        };
        if may_run()
            && matches!(self.has_runnable_input(workspace_id), Ok(false))
            && let Ok(changes) = MatterService::new(&self.data_home).admit_wait_signals(
                workspace_id,
                parse_iso_ms(&now_iso()).unwrap_or(0),
                &[],
            )
        {
            self.publish_matter_changes(workspace_id, &changes);
        }
        if !may_run() {
            return Ok(Vec::new());
        }
        Ok(self.supervisor.promote_queued(workspace_id, true)?.start)
    }

    /// Resolve the active runtime selection for an existing conversation (used by wake turns
    /// and model preparation when no fresh `ProjectInput` carries a per-input override).
    pub fn resolve_conversation_runtime_selection(
        &self,
        workspace_id: &str,
        conversation_id: &str,
    ) -> Result<DirectRuntimeSelection, ProjectError> {
        let profile = self
            .profiles
            .read_strict(workspace_id)?
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let ws_path = self
            .registry
            .get(workspace_id)?
            .map(|entry| PathBuf::from(entry.real_path))
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let fg = foreground::Foreground::open(self, &profile)?;
        if conversation_id != fg.logical {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        if let Some(runtime) = fg.head.runtime {
            return DirectRuntimeSelection::for_locked(
                &self.data_home,
                &ws_path,
                &runtime.locked,
                Some(&runtime.binding),
            );
        }
        DirectRuntimeSelection::resolve(
            &self.data_home,
            profile.runtime_binding.as_ref(),
            None,
            true,
        )
        .map_err(|error| ProjectError::code(error.code))
    }

    /// Resolve the runtime selection for the next runnable wake conversation of a workspace,
    /// so model preparation does not require a Peer Core model when the wake targets an
    /// external engine (Codex / Claude Code / ACP).
    pub fn resolve_pending_wake_runtime(
        &self,
        workspace_id: &str,
        main_conversation: Option<&str>,
    ) -> Option<DirectRuntimeSelection> {
        let target = self.pending_wake_target(workspace_id, main_conversation)?;
        self.resolve_conversation_runtime_selection(workspace_id, &target)
            .ok()
    }

    pub fn defer_coordination_after_model_failure(
        &self,
        workspace: &str,
        main: Option<&str>,
        code: &str,
    ) -> Result<(), ProjectError> {
        if self.holds_lease(workspace)
            && let Some(target) = self.pending_wake_target(workspace, main)
        {
            let events = self.supervisor.coordination_wakes(
                workspace,
                Some(&target),
                parse_iso_ms(&now_iso()).unwrap_or(0),
            )?;
            self.supervisor
                .retry_coordination_wakes(workspace, &target, &events, Some(code))?;
        }
        Ok(())
    }

    pub(super) fn pending_wake_target(
        &self,
        workspace_id: &str,
        main_conversation: Option<&str>,
    ) -> Option<String> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)?;
        let main_id = foreground::Foreground::open(self, &profile).ok()?.logical;
        if main_conversation.is_some_and(|id| id != main_id) {
            return None;
        }
        Some(main_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn maybe_run_wake_turn(
        &self,
        workspace_id: &str,
        ws_path: &Path,
        conv_id: &str,
        models: (Option<&NativeModel>, Option<&NativeModel>),
        worker_model_selection: Value,
        cancel: &CancellationToken,
    ) -> Result<Option<AgentTurnOutcome>, ProjectError> {
        // User-input priority preemption: skip wake turns if fresh user inputs await execution.
        if self.has_runnable_input(workspace_id)?
            || cancel.is_cancelled()
            || !self.holds_lease(workspace_id)
        {
            return Ok(None);
        }
        let Some(epoch) = self.lease_epoch(workspace_id) else {
            return Ok(None);
        };
        if !self.holds_lease_generation(workspace_id, &epoch) {
            return Ok(None);
        }
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let pending = self
            .supervisor
            .coordination_wakes(workspace_id, Some(conv_id), now_ms)?;
        let mut root_batch = self.inbox.take_batch(workspace_id, now_ms, true);
        if let Ok(changes) = MatterService::new(&self.data_home).admit_wait_signals(
            workspace_id,
            now_ms,
            &root_batch.events,
        ) {
            self.publish_matter_changes(workspace_id, &changes);
        }
        let matter_targets = crate::supervisor::checkpoint::worker_store(&self.data_home)
            .worker_targets(workspace_id)
            .unwrap_or_default();
        let matter_target = |event: &Value| {
            crate::wake_envelope::wake_event_session_id(event).and_then(|id| matter_targets.get(id))
        };
        let original_events = root_batch.events.len();
        root_batch.events.retain(|event| {
            matter_target(event).is_none() && event["payload"].get("workerEvent").is_none()
        });
        let filtered_presentation_hints = root_batch.events.len() < original_events;
        let global_main = self
            .profiles
            .read(workspace_id)
            .is_some_and(|p| p.is_global());
        let scope = Some(if global_main { workspace_id } else { conv_id });
        let Some(_conversation) = self.admit_conversation(workspace_id, conv_id, scope)? else {
            return Ok(None);
        };
        let coordination_events: Vec<_> = pending
            .into_iter()
            .filter(|event| event["targetConversationId"] == conv_id)
            .collect();
        let hold_key = workspace_id.to_owned();
        if self.is_wake_held(&hold_key, now_ms) {
            self.supervisor.settle_coordination_wakes(
                workspace_id,
                conv_id,
                &coordination_events,
                false,
                false,
            )?;
            return Ok(None);
        }
        if !self
            .active_wake_trials
            .lock()
            .is_ok_and(|mut active| active.insert(workspace_id.to_owned()))
        {
            return Ok(None);
        }
        let _admission = WakeAdmission {
            active: &self.active_wake_trials,
            workspace_id,
        };
        let mut batch = root_batch;
        let failed = self
            .inbox
            .restore_failed_wake(workspace_id, conv_id, &mut batch)?;
        if batch.events.is_empty()
            && coordination_events.is_empty()
            && !self.has_due_delivery(workspace_id, now_ms)
        {
            if filtered_presentation_hints {
                self.inbox
                    .commit_batch(workspace_id, batch.through_seq, true)?;
            }
            return Ok(None);
        }
        let sessions = self.supervisor.list_sessions(workspace_id);
        let mut ready = self
            .reconcile_deliveries(workspace_id, conv_id, now_ms, false, &batch.events)?
            .due;
        ready.retain(|session| !matter_targets.contains_key(&session.session_id));
        if let Some(failed) = failed.as_ref().filter(|failed| failed.retry_requested) {
            let pending = self
                .inbox
                .read_cursor_document(workspace_id)
                .pending_deliveries;
            for session in &sessions {
                if let Some(delivery) = pending.get(&session.session_id)
                    && delivery.stage == crate::inbox::DeliveryStage::Wake
                    && delivery.revision == session.updated_at
                    && !ready
                        .iter()
                        .any(|item| item.session_id == session.session_id)
                    && delivery::delivery_event(session, &batch.events)["eventId"]
                        .as_str()
                        .is_some_and(|id| failed.event_ids.iter().any(|saved| saved == id))
                {
                    ready.push(session.clone());
                }
            }
        }
        let mut unrelated_events = Vec::new();
        for event in &batch.events {
            if event["kind"] == "worker_question"
                && coordination_events.iter().any(|wake| {
                    wake["kind"] == "worker_question"
                        && wake["payload"]["requestId"] == event["payload"]["requestId"]
                })
            {
                continue;
            }

            if event["kind"] == "session_verified" && event["payload"]["acceptedBy"] == "policy" {
                continue;
            }
            let session = crate::wake_envelope::wake_event_session_id(event)
                .and_then(|id| sessions.iter().find(|session| session.session_id == id));
            let current_epoch = session
                .and_then(|session| session.follow_up_epoch)
                .unwrap_or(0);
            if event["payload"]["followUpEpoch"]
                .as_u64()
                .is_some_and(|epoch| epoch < current_epoch)
            {
                continue;
            }
            // Failed and interrupted workers bypass result delivery. Consume
            // their repair events locally while preserving the durable inbox.
            if let Some(session) = session
                && self.is_card_repair(session)?
            {
                continue;
            }
            if session.is_some_and(|s| {
                matches!(
                    s.status.as_str(),
                    "result_ready" | "accepted" | "cancelled" | "superseded"
                )
            }) && (crate::wake_envelope::is_result_delivery_event(event)
                || matches!(
                    event["kind"].as_str(),
                    Some(
                        "session_started"
                            | "session_spawned"
                            | "session_running"
                            | "progress"
                            | "stalled"
                            | "session_progress"
                    )
                ))
            {
                continue;
            }
            unrelated_events.push(event.clone());
        }
        let mut events = unrelated_events.clone();
        events.extend(
            ready
                .iter()
                .map(|session| delivery::delivery_event(session, &batch.events)),
        );
        if let Some(failed) = &failed {
            let mut ordered = Vec::new();
            for id in &failed.event_ids {
                if let Some(index) = events
                    .iter()
                    .position(|event| event["eventId"] == id.as_str())
                {
                    ordered.push(events.swap_remove(index));
                }
            }
            events = ordered;
            ready.retain(|session| {
                events.iter().any(|event| {
                    crate::wake_envelope::wake_event_session_id(event) == Some(&session.session_id)
                        && event["payload"]["deliveryRevision"] == session.updated_at
                })
            });
            unrelated_events.retain(|event| {
                failed
                    .event_ids
                    .iter()
                    .any(|id| event["eventId"] == id.as_str())
            });
        }
        if failed.is_none() {
            events.extend(coordination_events);
        }
        crate::orchestration::services::event_waits::recovery::recheck(
            &self.data_home,
            workspace_id,
            conv_id,
            &mut events,
        )?;
        if events.is_empty() || (failed.is_none() && is_routine_host_wake_wait(&events, &sessions))
        {
            self.inbox
                .commit_batch(workspace_id, batch.through_seq, true)?;
            return Ok(None);
        }
        let retry_turn = failed
            .as_ref()
            .filter(|failed| failed.retry_requested)
            .map(|failed| failed.turn_id.as_str());
        let (model, verifier_model) = models;
        let wake_cancel = cancel.child_token();
        let preempted = Arc::new(AtomicBool::new(false));
        if let Ok(mut active) = self.active_wakes.lock() {
            active.insert(
                workspace_id.to_owned(),
                ActiveWakeEntry {
                    turn_id: String::new(),
                    cancel: wake_cancel.clone(),
                    preempted: Arc::clone(&preempted),
                },
            );
        }
        let _wake_guard = ActiveWakeGuard {
            active: &self.active_wakes,
            workspace_id,
            preempted: Arc::clone(&preempted),
        };
        if self.has_runnable_input(workspace_id)? || cancel.is_cancelled() {
            return Ok(None);
        }
        self.supervisor.admit_coordination_wakes(&mut events)?;
        if events.is_empty() {
            return Ok(None);
        }
        let timed_trial = self.begin_timed_failure_trial(&hold_key);
        let wake_selection =
            match self.resolve_conversation_runtime_selection(workspace_id, conv_id) {
                Ok(selection) => selection,
                Err(err) => {
                    self.supervisor.settle_coordination_wakes(
                        workspace_id,
                        conv_id,
                        &events,
                        false,
                        false,
                    )?;
                    if self.holds_lease_generation(workspace_id, &epoch) {
                        self.supervisor.retry_coordination_wakes(
                            workspace_id,
                            conv_id,
                            &events,
                            Some(err.code),
                        )?;
                    }
                    return Err(err);
                }
            };
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let mut fg = foreground::Foreground::open(self, &profile)?;
        if fg.logical != conv_id {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        let fence = fg.fence(self, workspace_id)?;
        let outcome = Box::pin(self.run_logical_background(
            fence,
            &fg.bot,
            fg.head.generation,
            failed.as_ref().map(|f| f.turn_id.as_str()),
            &RunTurnOptions {
                workspace_id,
                workspace_path: ws_path,
                conversation_id: conv_id,
                kind: "wake",
                user_inputs: &[],
                wake_events: &events,
                worker_model_selection,
                holds_lease: true,
                manual_trial: timed_trial || retry_turn.is_some(),
            },
            model,
            verifier_model,
            TurnAdmission {
                retry_turn,
                preempted: Some(&preempted),
                ..Default::default()
            },
            &wake_selection,
            &wake_cancel,
        ))
        .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) if error.code == "background_effect_unknown" => return Ok(None),
            Err(error) => {
                self.supervisor.settle_coordination_wakes(
                    workspace_id,
                    conv_id,
                    &events,
                    false,
                    false,
                )?;
                if !wake_cancel.is_cancelled() && self.holds_lease_generation(workspace_id, &epoch)
                {
                    self.supervisor.retry_coordination_wakes(
                        workspace_id,
                        conv_id,
                        &events,
                        Some(error.code),
                    )?;
                }
                return Err(error);
            }
        };
        if !self.holds_lease_generation(workspace_id, &epoch) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        if matches!(&outcome.end,TurnEndKind::Failed{code} if code=="WAKE_TIMEOUT") {
            return Ok(Some(outcome));
        }
        self.record_failure_hold(
            &hold_key,
            &outcome,
            parse_iso_ms(&now_iso()).unwrap_or(now_ms),
        );
        if matches!(outcome.end, TurnEndKind::Preempted) {
            return Ok(Some(outcome));
        }
        let quiet = matches!(outcome.end, TurnEndKind::QuietSettled { .. });
        let observed = outcome.failure_hold.is_none()
            && !matches!(
                outcome.end,
                TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen | TurnEndKind::UserStopped
            );
        let rendered: Vec<_> = events
            .iter()
            .filter(|event| {
                event["eventId"].as_str().is_some_and(|id| {
                    outcome
                        .coordination_event_ids
                        .iter()
                        .any(|rendered| rendered == id)
                })
            })
            .cloned()
            .collect();
        self.supervisor.settle_coordination_wakes(
            workspace_id,
            conv_id,
            &rendered,
            observed,
            quiet
                && outcome.messaged_session_ids.is_empty()
                && outcome.spawned_session_ids.is_empty(),
        )?;
        if !wake_cancel.is_cancelled() {
            let failure = match &outcome.end {
                TurnEndKind::Failed { code } => Some(code.as_str()),
                TurnEndKind::CircuitOpen => Some("circuit_open"),
                _ if !observed => Some("coordination_turn_failed"),
                _ => None,
            };
            self.supervisor
                .retry_coordination_wakes(workspace_id, conv_id, &events, failure)?;
        }
        self.publish_matter_changes(workspace_id, &outcome.matter_changes);
        if events.iter().any(|event| event["botWaitId"].is_string()) {
            crate::orchestration::services::event_waits::recovery::recheck(
                &self.data_home,
                workspace_id,
                conv_id,
                &mut events,
            )?;
        }
        let finished_ms = parse_iso_ms(&now_iso()).unwrap_or(now_ms);
        self.reconcile_deliveries(workspace_id, conv_id, finished_ms, false, &[])?;
        let can_advance = outcome.failure_hold.is_none()
            && !matches!(
                outcome.end,
                TurnEndKind::CircuitOpen | TurnEndKind::UserStopped
            )
            && (!matches!(outcome.end, TurnEndKind::Failed { .. })
                || (!ready.is_empty() && unrelated_events.is_empty()));
        if !can_advance
            && matches!(
                outcome.end,
                TurnEndKind::Failed { .. } | TurnEndKind::UserStopped
            )
        {
            let inbox_events = events
                .iter()
                .filter(|event| event["coordinationWakeId"].is_null())
                .cloned()
                .collect::<Vec<_>>();
            if !inbox_events.is_empty() && !batch.events.is_empty() {
                self.inbox.record_failed_wake(
                    workspace_id,
                    conv_id,
                    &outcome.turn_id,
                    batch.through_seq,
                    &inbox_events,
                )?;
            }
        }
        self.finish_delivery_attempt(
            workspace_id,
            &ready,
            finished_ms,
            &outcome,
            can_advance.then_some(batch.through_seq),
        )?;
        Ok(Some(outcome))
    }
}
