use super::*;

impl NativeProjectHost {
    /// Foreground host tick for interactive TUI: runs user inputs, promotes queued workers without
    /// blocking on them, and drains wake turns only when no fresh user inputs are waiting.
    pub async fn tick_foreground(
        &self,
        workspace_id: &str,
        model: &NativeModel,
        worker_model_selection: Value,
        cancel: &CancellationToken,
    ) -> Result<ForegroundTickReport, ProjectError> {
        self.tick_foreground_with_verifier(
            workspace_id,
            model,
            None,
            worker_model_selection,
            cancel,
        )
        .await
    }

    pub async fn tick_foreground_with_verifier(
        &self,
        workspace_id: &str,
        model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        worker_model_selection: Value,
        cancel: &CancellationToken,
    ) -> Result<ForegroundTickReport, ProjectError> {
        self.tick_foreground_after_delivery(
            workspace_id,
            (Some(model), verifier_model),
            worker_model_selection,
            cancel,
            None,
        )
        .await
    }

    pub async fn tick_foreground_after_delivery(
        &self,
        workspace_id: &str,
        (model, verifier_model): (Option<&NativeModel>, Option<&NativeModel>),
        worker_model_selection: Value,
        cancel: &CancellationToken,
        prepared: Option<PreparedInputDelivery>,
    ) -> Result<ForegroundTickReport, ProjectError> {
        let Some((conv_id, ws_path, mut report, stopped)) = self
            .run_user_input_phase(
                workspace_id,
                model,
                verifier_model,
                &worker_model_selection,
                cancel,
                prepared,
            )
            .await?
        else {
            return Ok(ForegroundTickReport {
                workspace_id: workspace_id.to_owned(),
                held_lease: false,
                inputs_consumed: 0,
                delivery_commit_failed: false,
                bot_turns_run: 0,
                promoted_session_ids: Vec::new(),
                wake_turns_run: 0,
                last_turn: None,
                continue_user_inputs: false,
            });
        };
        if stopped {
            let user_stopped = matches!(
                report.last_turn.as_ref().map(|turn| &turn.end),
                Some(TurnEndKind::UserStopped)
            );
            if !cancel.is_cancelled()
                && !user_stopped
                && !self.takeover_requested(workspace_id)
                && self.holds_lease(workspace_id)
            {
                let promoted = self.supervisor.promote_queued(workspace_id, true)?;
                report.promoted_session_ids = promoted.start;
            }
            return Ok(report);
        }

        let epoch = self
            .lease_epoch(workspace_id)
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let promoted = self.supervisor.promote_queued(workspace_id, true)?;
        report.promoted_session_ids = promoted.start;

        let wake = self
            .maybe_run_wake_turn(
                workspace_id,
                &ws_path,
                &conv_id,
                (model, verifier_model),
                worker_model_selection,
                cancel,
            )
            .await;
        // Promotion has committed queued -> running. Never drop the only start
        // notification when the independent inbox claim fails. The inbox keeps
        // its own cursor and retry budget and no wake is counted on failure.
        let keep_starts = |error: ProjectError| {
            if report.promoted_session_ids.is_empty()
                || cancel.is_cancelled()
                || self.takeover_requested(workspace_id)
                || !self.holds_lease_generation(workspace_id, &epoch)
            {
                return Err(error);
            }
            peer_runtime::diagnostics::stderr_line(format_args!(
                "project-host tick failed after Worker promotion: {}",
                error.code
            ));
            Ok(())
        };
        let outcome = match wake {
            Err(error) => {
                keep_starts(error)?;
                return Ok(report);
            }
            Ok(outcome) => outcome,
        };
        if let Some(outcome) = outcome {
            report.wake_turns_run += 1;
            report.last_turn = Some(outcome);
            if !cancel.is_cancelled() && self.holds_lease_generation(workspace_id, &epoch) {
                let starts = match self.supervisor.promote_queued(workspace_id, true) {
                    Err(error) => {
                        keep_starts(error)?;
                        return Ok(report);
                    }
                    Ok(promoted) => promoted.start,
                };
                for id in starts {
                    if !report.promoted_session_ids.contains(&id) {
                        report.promoted_session_ids.push(id);
                    }
                }
            }
        }

        Ok(report)
    }

    /// Execute one previously promoted delegated session asynchronously with optional verifier.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_promoted_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        max_turns: impl Into<Option<usize>>,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_promoted_session_with_output(
            workspace_id,
            session_id,
            worker_model,
            verifier_model,
            worker_permission,
            None,
            max_turns,
            cancel,
        ))
        .await
    }

    /// Observe the worker's native conversation events while it holds the host lease.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_promoted_session_with_output(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        max_turns: impl Into<Option<usize>>,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_promoted_worker(
            workspace_id,
            session_id,
            Some(worker_model),
            verifier_model,
            worker_permission,
            output,
            max_turns.into(),
            cancel,
        ))
        .await
    }

    pub async fn run_promoted_external_worker(
        &self,
        workspace_id: &str,
        session_id: &str,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_promoted_external_worker_with_output(
            workspace_id,
            session_id,
            verifier_model,
            worker_permission,
            None,
            cancel,
        ))
        .await
    }

    pub async fn run_promoted_external_worker_with_output(
        &self,
        workspace_id: &str,
        session_id: &str,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_promoted_worker(
            workspace_id,
            session_id,
            None,
            verifier_model,
            worker_permission,
            output,
            None,
            cancel,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_promoted_worker(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: Option<&NativeModel>,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        max_turns: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let launched = self
            .supervisor
            .find_plan_by_session(workspace_id, session_id);
        let is_legacy = launched
            .as_ref()
            .is_some_and(|p| p["delegationOrigin"]["coordinationBinding"].is_object());
        if is_legacy {
            self.release_lease(workspace_id)?;
        }
        let lease_epoch = self.lease_epoch(workspace_id);
        let run_res = Box::pin(self.supervisor.run_session_episode_with_verifier_owned(
            workspace_id,
            session_id,
            worker_model,
            verifier_model,
            worker_permission,
            output,
            max_turns,
            cancel,
            || {
                is_legacy
                    || lease_epoch
                        .as_deref()
                        .is_some_and(|epoch| self.holds_lease_generation(workspace_id, epoch))
            },
        ))
        .await;
        if is_legacy {
            let _ = self.ensure_lease(workspace_id)?;
        } else if !cancel.is_cancelled() && self.holds_lease(workspace_id) {
            let _ = self.ensure_lease(workspace_id);
            // The episode and its run-lease guard have returned. Only inspect
            // the exact attempt we launched. A normal result is already
            // excluded by the store, even if the transport reported failure.
            if let Some(plan) = launched.as_ref()
                && plan["delegationOrigin"]["matterId"].is_string()
                && lease_epoch
                    .as_deref()
                    .is_some_and(|epoch| self.holds_lease_generation(workspace_id, epoch))
            {
                self.recover_worker_results_for(workspace_id, Some(plan))?;
            }
        }
        run_res
    }

    /// Run one full native host synchronization cycle for `workspace_id`:
    /// 1. Lease acquisition / heartbeat (if another host holds fresh lease, returns immediately as client).
    /// 2. Startup recovery once per lease epoch.
    /// 3. Consume durable `InputQueue` into bot conversation.
    /// 4. Drive main Bot cognition for pending user inputs (user input preempts wakes).
    /// 5. Promote & execute eligible delegated work sessions via `NativeSessionHost`.
    /// 6. Drain `ProjectInbox` wake events unless preempted by fresh user inputs.
    pub async fn tick(
        &self,
        workspace_id: &str,
        model: &NativeModel,
        worker_model_selection: Value,
        worker_permission: &mut impl PermissionInput,
        cancel: &CancellationToken,
    ) -> Result<HostTickReport, ProjectError> {
        let Some((conv_id, ws_path, fg, stopped)) = self
            .run_user_input_phase(
                workspace_id,
                Some(model),
                None,
                &worker_model_selection,
                cancel,
                None,
            )
            .await?
        else {
            return Ok(HostTickReport {
                workspace_id: workspace_id.to_owned(),
                held_lease: false,
                inputs_consumed: 0,
                bot_turns_run: 0,
                sessions_promoted: 0,
                sessions_executed: 0,
                wake_turns_run: 0,
                last_turn: None,
            });
        };
        let mut report = HostTickReport {
            workspace_id: fg.workspace_id,
            held_lease: fg.held_lease,
            inputs_consumed: fg.inputs_consumed,
            bot_turns_run: fg.bot_turns_run,
            sessions_promoted: 0,
            sessions_executed: 0,
            wake_turns_run: fg.wake_turns_run,
            last_turn: fg.last_turn,
        };
        if stopped {
            return Ok(report);
        }

        // Step 3: Promote queued delegated work sessions and run ready episodes.
        let promoted = self.supervisor.promote_queued(workspace_id, true)?;
        report.sessions_promoted = promoted.start.len();
        for sid in promoted.start {
            if cancel.is_cancelled() {
                break;
            }
            if Box::pin(self.run_promoted_session(
                workspace_id,
                &sid,
                model,
                None,
                worker_permission,
                crate::DEFAULT_WORKER_MAX_TURNS,
                cancel,
            ))
            .await
            .is_ok()
            {
                report.sessions_executed += 1;
            }
        }

        if self.takeover_requested(workspace_id) {
            report.held_lease = false;
            let _ = self.release_lease(workspace_id);
            return Ok(report);
        }

        // Refresh lease heartbeat after worker execution before draining inbox wakes.
        if !cancel.is_cancelled() && self.holds_lease(workspace_id) {
            let _ = self.ensure_lease(workspace_id);
        }

        // Step 4: Drain ProjectInbox wake events unless preempted by fresh user inputs.
        if let Some(outcome) = self
            .maybe_run_wake_turn(
                workspace_id,
                &ws_path,
                &conv_id,
                (Some(model), None),
                worker_model_selection,
                cancel,
            )
            .await?
        {
            report.wake_turns_run += 1;
            report.last_turn = Some(outcome);
        }

        Ok(report)
    }
}
