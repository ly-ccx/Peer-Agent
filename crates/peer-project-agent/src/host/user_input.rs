use super::*;

impl NativeProjectHost {
    /// Resolve a role model using this bot profile's `modelPolicy` and global `settings.json`.
    pub fn resolve_bot_model_selection(
        &self,
        workspace_id: &str,
        role: &str,
        explicit_provider: Option<&str>,
        explicit_model: Option<&str>,
        explicit_effort: Option<&str>,
        fast: bool,
    ) -> Result<
        peer_runtime::model_catalog::ExecSelection,
        peer_runtime::model_catalog::ExecSelectionError,
    > {
        let profile = self.profiles.read(workspace_id);
        peer_runtime::model_catalog::resolve_role_model(
            &self.data_home,
            role,
            profile.as_ref().and_then(|p| p.model_policy.as_ref()),
            explicit_provider,
            explicit_model,
            explicit_effort,
            fast,
        )
    }

    /// Submit a durable user input to the shared `InputQueue` (works both as Host and Client).
    pub fn submit_user_input(
        &self,
        workspace_id: &str,
        input_id: &str,
        text: &str,
        answer_to: Option<String>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_user_input_with_attachments(workspace_id, input_id, text, answer_to, vec![])
    }

    /// Submit a durable user input with normalized multimodal attachments to `InputQueue`.
    pub fn submit_user_input_with_attachments(
        &self,
        workspace_id: &str,
        input_id: &str,
        text: &str,
        answer_to: Option<String>,
        attachments: Vec<Value>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_user_input_full(&SubmitInputRequest {
            workspace_id,
            input_id,
            surface: "tui",
            text,
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments,
            answer_to,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        })
    }

    pub fn prepare_input_delivery(
        &self,
        workspace_id: &str,
    ) -> Result<PreparedInputDelivery, ProjectError> {
        let epoch = self
            .lease_epoch(workspace_id)
            .filter(|epoch| self.holds_lease_generation(workspace_id, epoch))
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        if !self.recovery.is_ready(workspace_id, true) {
            return Err(ProjectError::code("RECOVERY_REQUIRED"));
        }
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let fg = foreground::Foreground::open(self, &profile)?;
        let head = fg
            .kernel
            .queued_foreground(workspace_id, &fg.bot, &fg.logical)
            .map_err(foreground::error)?;
        Ok(PreparedInputDelivery { epoch, head })
    }

    pub async fn tick_retained_domains(
        &self,
        workspace_id: &str,
        models: (Option<&NativeModel>, Option<&NativeModel>),
        worker: Value,
        cancel: &CancellationToken,
    ) -> Result<ForegroundTickReport, ProjectError> {
        let epoch = self
            .lease_epoch(workspace_id)
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        self.tick_foreground_after_delivery(
            workspace_id,
            models,
            worker,
            cancel,
            Some(PreparedInputDelivery { epoch, head: None }),
        )
        .await
    }

    pub(super) async fn run_user_input_phase(
        &self,
        workspace_id: &str,
        model: Option<&NativeModel>,
        verifier_model: Option<&NativeModel>,
        worker_model_selection: &Value,
        cancel: &CancellationToken,
        prepared: Option<PreparedInputDelivery>,
    ) -> Result<Option<(String, PathBuf, ForegroundTickReport, bool)>, ProjectError> {
        let mut report = ForegroundTickReport {
            workspace_id: workspace_id.to_owned(),
            held_lease: false,
            inputs_consumed: 0,
            delivery_commit_failed: false,
            bot_turns_run: 0,
            promoted_session_ids: Vec::new(),
            wake_turns_run: 0,
            last_turn: None,
            continue_user_inputs: false,
        };
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let conv_id = foreground::Foreground::open(self, &profile)?.logical;
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);

        let delivery = if let Some(prepared) = prepared {
            if !self.holds_lease_generation(workspace_id, &prepared.epoch) {
                return Ok(None);
            }
            prepared
        } else {
            if matches!(
                self.ensure_lease(workspace_id)?,
                LeaseStatus::HeldByOther(_)
            ) {
                return Ok(None);
            }
            if !self
                .recovery
                .is_ready(workspace_id, self.holds_lease(workspace_id))
            {
                Box::pin(self.recover_workspace_barrier(workspace_id, cancel)).await?;
            }
            self.prepare_input_delivery(workspace_id)?
        };
        report.held_lease = true;
        if self.takeover_requested(workspace_id) {
            return Ok(Some((conv_id, ws_path, report, true)));
        }
        self.pump_matter_async(workspace_id, Some(&conv_id), cancel)
            .await;
        self.drive_prepared_input(
            workspace_id,
            delivery,
            (model, verifier_model),
            worker_model_selection,
            cancel,
            &mut report,
        )
        .await?;
        let stopped = report.continue_user_inputs
            || report.last_turn.as_ref().is_some_and(|o| o.halt_foreground)
            || cancel.is_cancelled()
            || self.takeover_requested(workspace_id);
        Ok(Some((conv_id, ws_path, report, stopped)))
    }
}
