//! Host admission and durable generation changes share the registration fence.
use super::*;
use crate::vnext::{actions::acquire_fence, projection::Main};
use peer_store::matter::v10 as db;

pub(super) struct Foreground {
    pub kernel: db::MatterKernelV10,
    pub bot: String,
    pub logical: String,
    pub head: db::ForegroundHead,
}
pub(super) fn error(e: db::Error) -> ProjectError {
    ProjectError::code(match e {
        db::Error::OperationConflict => "HANDOFF_OPERATION_CONFLICT",
        db::Error::Conflict => "HANDOFF_SOURCE_CHANGED",
        db::Error::Fenced => "LEASE_REQUIRED",
        _ => "MATTER_STORE_UNAVAILABLE",
    })
}
impl Foreground {
    pub(super) fn open(host: &NativeProjectHost, p: &BotProfile) -> Result<Self, ProjectError> {
        let bot = p
            .registration_id
            .clone()
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let kernel = db::MatterKernelV10::open_live(&host.data_home).map_err(error)?;
        let logical = kernel
            .logical_for_bot(&p.workspace_id, &bot)
            .map_err(error)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let head = kernel
            .foreground_head(&p.workspace_id, &bot, &logical)
            .map_err(error)?;
        Ok(Self {
            kernel,
            bot,
            logical,
            head,
        })
    }
    pub(super) fn fence<'a>(
        &mut self,
        host: &'a NativeProjectHost,
        w: &'a str,
    ) -> Result<db::Fence<'a>, ProjectError> {
        let f = acquire_fence(
            host,
            &mut self.kernel,
            Main {
                workspace: w,
                bot: &self.bot,
                logical: &self.logical,
            },
            None,
        )
        .map_err(|_| ProjectError::code("LEASE_REQUIRED"))?;
        Ok(db::Fence {
            workspace: w,
            owner: host.host_id(),
            generation: f.generation,
            now: f.now,
        })
    }
    fn flush_timeline(&mut self, host: &NativeProjectHost, w: &str) -> Result<(), ProjectError> {
        let fence = self.fence(host, w)?;
        for _ in 0..64 {
            if self
                .kernel
                .commit_next_timeline_item(fence, &self.logical)
                .map_err(error)?
                .is_none()
            {
                break;
            }
        }
        Ok(())
    }
    pub(super) fn rotate(
        &mut self,
        host: &NativeProjectHost,
        w: &str,
        key: &str,
        digest: &str,
        target: Option<&db::FrozenRuntime>,
    ) -> Result<db::ForegroundHead, ProjectError> {
        let f = self.fence(host, w)?;
        self.kernel
            .rotate_foreground(
                db::Operation { fence: f, key },
                &self.bot,
                &self.logical,
                self.head.revision,
                digest,
                target,
            )
            .map_err(error)
    }
}

impl NativeProjectHost {
    /// Standalone host drivers consume a single scheduler claim. An RPC host
    /// runs its own UnifiedScheduler and only calls the retained-domain tick.
    pub(super) async fn drive_prepared_input(
        &self,
        w: &str,
        prepared: PreparedInputDelivery,
        models: (Option<&NativeModel>, Option<&NativeModel>),
        worker: &Value,
        cancel: &CancellationToken,
        report: &mut ForegroundTickReport,
    ) -> Result<(), ProjectError> {
        use peer_protocol::projection::{CauseCode, FailureSubjectV1};
        let Some((attempt, admission)) = prepared.head else {
            return Ok(());
        };
        if !self.holds_lease_generation(w, &prepared.epoch) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let profile = self
            .profiles
            .read(w)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let mut fg = Foreground::open(self, &profile)?;
        let f = fg.fence(self, w)?;
        if cancel.is_cancelled() {
            if let Some(turn_id) = fg
                .kernel
                .cancel_suspended(f, &fg.logical, &attempt)
                .map_err(error)?
            {
                self.runner().set_activity_phase(w, "stopped", None, true);
                report.last_turn = Some(AgentTurnOutcome {
                    turn_id,
                    end: TurnEndKind::UserStopped,
                    spawned_session_ids: vec![],
                    messaged_session_ids: vec![],
                    coordination_event_ids: vec![],
                    matter_changes: vec![],
                    tool_calls: 0,
                    evidenced_results: vec![],
                    question: None,
                    failure_hold: None,
                    failure_card_in_thread: false,
                    delivery_commit_failed: false,
                    halt_foreground: true,
                });
            }
            return Ok(());
        }
        if let Some((id, Some(m))) = fg
            .kernel
            .queued_target(w, &fg.bot, &fg.logical)
            .map_err(error)?
            && id == attempt
            && self.is_candidate_review_active(w, &m)
        {
            report.continue_user_inputs = self.preempt_candidate_review(w, &m);
            return Ok(());
        }
        if admission.binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer
            && matches!(
                peer_store::ModelConfigStore::new(self.data_home())
                    .begin(std::time::Duration::ZERO, None)
                    .and_then(|lock| lock.finish()),
                Err(peer_store::StoreError::LockBusy)
            )
        {
            fg.kernel
                .configuration_hold(f, &fg.bot, &fg.logical, &attempt)
                .map_err(error)?;
            return fg.flush_timeline(self, w);
        }
        let mut claim = match fg
            .kernel
            .claim_queued_attempt(
                db::Operation {
                    key: &uuid::Uuid::new_v4().to_string(),
                    fence: f,
                },
                &fg.logical,
                f.now + self.input_lease_ms(),
                Some(&attempt),
            )
            .map_err(error)?
        {
            Some(a) => a,
            None => return Ok(()),
        };
        let cancel = &cancel.child_token();
        let _lease = self.keep_input_alive(f, &prepared.epoch, &claim, cancel)?;
        let input = fg
            .kernel
            .claimed_input(f, &fg.bot, &fg.logical, &claim)
            .map_err(error)?
            .ok_or_else(|| ProjectError::code("ADMISSION_DENIED"))?;
        let check = || {
            if admission.binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer {
                peer_store::ModelConfigStore::new(self.data_home())
                    .begin(std::time::Duration::ZERO, None)
                    .and_then(|lock| lock.finish())
                    .map_err(|_| CauseCode::ConfigReadFailed)?;
            }
            self.revalidate_input(w, &admission)?;
            if admission.binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer {
                let selected = peer_runtime::model_catalog::resolve_harness_model(
                    self.data_home(),
                    "project_agent",
                    profile.model_policy.as_ref(),
                    &admission.binding,
                )
                .map_err(|_| CauseCode::ModelMismatch)?;
                let model = models.0.ok_or(CauseCode::ModelLoadFailed)?;
                if !model.matches_catalog_route(
                    &selected.entry.provider_id,
                    selected.entry.entry_id.as_deref(),
                    &selected.entry.model_id,
                ) {
                    return Err(CauseCode::ModelMismatch);
                }
            }
            Ok(())
        };
        let failed = |reason| {
            let facts = crate::vnext::host::fault(reason, ());
            facts
                .bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: attempt.clone(),
                    },
                    None,
                    facts.default_retryable()
                        && !matches!(reason, CauseCode::ModelMismatch | CauseCode::BindingInvalid),
                    true,
                )
                .map_err(|_| ProjectError::code("ADMISSION_DENIED"))
        };
        let key = uuid::Uuid::new_v4().to_string();
        report.inputs_consumed = usize::from(!input.continuation);
        if let Err(cause) = check() {
            let cause = if input.continuation {
                CauseCode::BindingInvalid
            } else {
                cause
            };
            fg.kernel
                .transition_attempt(
                    db::Operation {
                        key: &key,
                        fence: f,
                    },
                    &attempt,
                    claim.version,
                    db::Transition::Failed(&failed(cause)?),
                )
                .map_err(error)?;
        } else {
            let turn = input
                .reissue_turn
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            fg.kernel
                .transition_attempt(
                    db::Operation {
                        key: &key,
                        fence: f,
                    },
                    &attempt,
                    claim.version,
                    db::Transition::Running(&turn),
                )
                .map_err(error)?;
            claim.version += 1;
            if input.isolated
                || (input.matter.is_some()
                    && input.admission.binding.kind
                        != peer_protocol::runtime_harness::RuntimeKind::Peer)
            {
                let token = db::InputTransport {
                    workspace: w.into(),
                    bot: fg.bot.clone(),
                    logical: fg.logical.clone(),
                    matter: input.matter.clone(),
                    attempt: claim.attempt_id.clone(),
                    turn,
                    version: claim.version,
                    generation: f.generation,
                    lease_generation: claim.lease_generation,
                };
                let authority = || {
                    self.holds_lease_generation(w, &prepared.epoch)
                        && self.revalidate_input(w, &input.admission).is_ok()
                };
                let outcome = crate::vnext::input::execute_isolated(
                    self.data_home(),
                    &input,
                    token,
                    models.0,
                    &authority,
                    cancel,
                )
                .await;
                let op = db::Operation {
                    fence: fg.fence(self, w)?,
                    key: &format!("input-finish:{attempt}"),
                };
                match outcome {
                    Ok(text) if authority() => {
                        fg.kernel
                            .commit_turn_answer(op, &fg.bot, &fg.logical, &claim, &text)
                            .map_err(error)?;
                    }
                    Err(Some(cause)) => {
                        fg.kernel
                            .transition_attempt(
                                op,
                                &attempt,
                                claim.version,
                                db::Transition::Failed(&failed(cause)?),
                            )
                            .map_err(error)?;
                    }
                    _ => {
                        fg.kernel
                            .transition_attempt(
                                op,
                                &attempt,
                                claim.version,
                                db::Transition::LostExecution,
                            )
                            .map_err(error)?;
                    }
                }
                report.bot_turns_run = 1;
                report.continue_user_inputs = true;
            } else {
                let result = Box::pin(self.run_logical_input(
                    crate::runner::LogicalInputTurn {
                        fence: f,
                        bot: &fg.bot,
                        logical: &fg.logical,
                        claim: &claim,
                        turn: &turn,
                        worker_selection: worker.clone(),
                    },
                    None,
                    models.0,
                    models.1,
                    cancel,
                ))
                .await;
                let fence = fg.fence(self, w)?;
                let op = db::Operation {
                    fence,
                    key: &uuid::Uuid::new_v4().to_string(),
                };
                match &result {
                    Ok(_)
                        if input.admission.binding.kind
                            != peer_protocol::runtime_harness::RuntimeKind::Peer => {}
                    Ok(out)
                        if matches!(
                            out.end,
                            TurnEndKind::ReplyCommitted { .. }
                                | TurnEndKind::Yielded
                                | TurnEndKind::AwaitingChildren { .. }
                                | TurnEndKind::UserStopped
                        ) => {}
                    _ if let Some(v) = fg
                        .kernel
                        .sealed_attempt_version(fence, &fg.logical, &claim)
                        .map_err(error)? =>
                    {
                        fg.kernel
                            .transition_attempt(op, &attempt, v, db::Transition::EffectUnknown)
                            .map_err(error)?;
                    }
                    Ok(out) if matches!(&out.end,TurnEndKind::Failed{code} if code=="model_stream_incomplete" || (out.tool_calls>0 && code=="model_http_rejected")) =>
                    {
                        fg.kernel
                            .transition_attempt(
                                op,
                                &attempt,
                                claim.version,
                                db::Transition::Interrupted(
                                    &failed(CauseCode::Unknown)?,
                                    out.tool_calls,
                                ),
                            )
                            .map_err(error)?;
                    }
                    Ok(out)
                        if out.tool_calls == 0
                            && matches!(
                                out.end,
                                TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen
                            ) =>
                    {
                        fg.kernel
                            .transition_attempt(
                                op,
                                &attempt,
                                claim.version,
                                db::Transition::Failed(&failed(CauseCode::Unknown)?),
                            )
                            .map_err(error)?;
                    }
                    _ => {
                        fg.kernel
                            .transition_attempt(
                                op,
                                &attempt,
                                claim.version,
                                db::Transition::LostExecution,
                            )
                            .map_err(error)?;
                    }
                }
                report.bot_turns_run = 1;
                let outcome = result?;
                self.record_failure_hold(w, &outcome, fence.now);
                report.delivery_commit_failed = outcome.delivery_commit_failed;
                report.continue_user_inputs = true;
                report.last_turn = Some(outcome);
            }
        }
        fg.flush_timeline(self, w)?;
        report.continue_user_inputs &= fg
            .kernel
            .queued_foreground(w, &fg.bot, &fg.logical)
            .map_err(error)?
            .is_some();
        Ok(())
    }
}

pub(super) struct ActiveInput {
    workspace: String,
    original: String,
    cancel: CancellationToken,
}
pub(crate) struct ActiveInputGuard<'a>(&'a NativeProjectHost, String);
impl Drop for ActiveInputGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.0.active_inputs.lock() {
            active.remove(&self.1);
        }
    }
}
impl NativeProjectHost {
    pub(crate) fn active_input_guard(
        &self,
        w: &str,
        original: String,
        turn: &str,
        cancel: CancellationToken,
    ) -> Result<ActiveInputGuard<'_>, ProjectError> {
        let mut active = self
            .active_inputs
            .lock()
            .map_err(|_| ProjectError::code("foreground_attempt_fenced"))?;
        if active.contains_key(turn) {
            return Err(ProjectError::code("foreground_attempt_fenced"));
        }
        active.insert(
            turn.into(),
            ActiveInput {
                workspace: w.into(),
                original,
                cancel,
            },
        );
        Ok(ActiveInputGuard(self, turn.into()))
    }
    pub fn stop_logical_input(&self, w: &str, id: &str) -> bool {
        if !self.holds_lease(w) {
            return false;
        }
        let suspended = || -> Option<String> {
            let profile = self.profiles.read(w).filter(BotProfile::is_active)?;
            let mut fg = Foreground::open(self, &profile).ok()?;
            let f = fg.fence(self, w).ok()?;
            fg.kernel.cancel_suspended(f, &fg.logical, id).ok()?
        };
        if let Some(turn) = suspended() {
            if self
                .runner()
                .activity_for(w)
                .is_some_and(|a| a.turn_id == turn)
            {
                self.runner().set_activity_phase(w, "stopped", None, true);
            }
            return true;
        }
        if let Ok(active) = self.active_inputs.lock()
            && let Some((_, input)) = active.iter().find(|(current, row)| {
                row.workspace == w && (current.as_str() == id || row.original == id)
            })
        {
            input.cancel.cancel();
            return true;
        }
        false
    }
}
