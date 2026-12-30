//! A failed input retains its original provider even after a context reset.
//! Native sessions, tools, history and drafts never cross the admission boundary.
use super::*;
use peer_project_agent::vnext::{
    self, VNextError as Error,
    host::{fault, prepare},
    scheduler::{Commit, Job},
};
use peer_protocol::{projection::FailureSubjectV1, runtime_harness::RuntimeKind};
use peer_store::matter::v10 as db;

struct Turn {
    _lease: peer_project_agent::host::AttemptLease,
    rt: Arc<ProjectHostRuntime>,
    item: db::DueItem,
    writer: db::WorkspaceWriterState,
    epoch: String,
    a: db::ClaimedTurnAttempt,
    interrupted: Option<usize>,
    renewal: Option<peer_runtime::model::AccountRenewal>,
    turn_still_active: bool,
    was_autonomous_wake: bool,
}
type Outcome = Result<Option<String>, Option<FailureFacts>>;
impl Turn {
    fn fence(&self, now: i64) -> db::Fence<'_> {
        db::Fence {
            workspace: &self.item.workspace_id,
            owner: &self.writer.owner,
            generation: self.writer.generation,
            now,
        }
    }
    fn current(&self) -> bool {
        self.rt.is_enabled()
            && self
                .rt
                .host
                .holds_lease_generation(&self.item.workspace_id, &self.epoch)
    }
    fn read(&self, k: &db::MatterKernelV10, now: i64) -> Result<db::ClaimedInput, Cause> {
        self.read_at(k, now, self.renewal.as_ref())
    }
    fn read_at(
        &self,
        k: &db::MatterKernelV10,
        now: i64,
        renewal: Option<&peer_runtime::model::AccountRenewal>,
    ) -> Result<db::ClaimedInput, Cause> {
        if !self.current() {
            return Err(Cause::AdmissionDenied);
        }
        let input = k
            .claimed_input(self.fence(now), &self.item.bot_id, &self.item.key, &self.a)
            .map_err(|_| Cause::BindingInvalid)?
            .ok_or(Cause::BindingInvalid)?;
        self.rt
            .host
            .validate_attempt_account(
                &self.item.workspace_id,
                &input.admission,
                &self.a.attempt_id,
                renewal,
            )
            .map_err(|cause| {
                if input.continuation {
                    Cause::BindingInvalid
                } else {
                    cause
                }
            })?;
        Ok(input)
    }
    fn read_current(&self) -> Result<db::ClaimedInput, Cause> {
        let reader = db::MatterKernelV10::open_live_readonly(&self.rt.data_home)
            .map_err(|_| Cause::AdmissionDenied)?;
        self.read(&reader, chrono::Utc::now().timestamp_millis())
    }

    fn start(&mut self, turn: &str, end: &mut db::MainChatEnd) -> Result<db::ClaimedInput, Cause> {
        let actor = db::actor_for(&self.rt.data_home).map_err(|_| Cause::AdmissionDenied)?;
        // Account and profile checks can touch disk. Never run them on
        // the actor's writer connection. The transition rechecks the CAS.
        let input = self.read_current()?;
        actor
            .with_kernel(true, |k| {
                k.transition_attempt_with_end(
                    db::Operation {
                        key: &format!("start:{}:{}", self.a.attempt_id, self.a.lease_generation),
                        fence: self.fence(chrono::Utc::now().timestamp_millis()),
                    },
                    &self.a.attempt_id,
                    self.a.version,
                    db::Transition::Running(turn),
                    Some(end),
                )
            })
            .map_err(|_| Cause::AdmissionDenied)?;
        if end.committed() {
            return Err(Cause::AdmissionDenied);
        }
        self.a.version += 1;
        crate::worker_delivery_rpc::sync_main_chat_slot(
            &self.rt,
            &self.item.workspace_id,
            &self.item.key,
            peer_store::matter::v11::ExecutionSlotPhase::Preparing,
            Some(turn.to_owned()),
            Some(false),
        );
        Ok(input)
    }
    async fn execute(
        &mut self,
        input: db::ClaimedInput,
        cancel: &CancellationToken,
        end: &mut db::MainChatEnd,
    ) -> Outcome {
        if input.surface == "autonomous_wake" {
            self.was_autonomous_wake = true;
        }
        let failure = |c| Some(fault(c, ()));
        let binding = &input.admission.binding;
        let peer = if binding.kind == RuntimeKind::Peer {
            let profile = self
                .rt
                .host
                .profiles()
                .read(&self.item.workspace_id)
                .ok_or_else(|| failure(Cause::ProfileMissing))?;
            let sel = peer_runtime::model_catalog::resolve_harness_model(
                &self.rt.data_home,
                "project_agent",
                profile.model_policy.as_ref(),
                binding,
            )
            .map_err(|_| failure(Cause::ModelMismatch))?;
            let mut loaded = None;
            prepare(
                cancel.clone(),
                MODEL_PREPARATION_TIMEOUT,
                &sel.entry.model_id,
                async {
                    let (model, provider) = self
                        .rt
                        .prepare_role_model(
                            &self.item.workspace_id,
                            "project_agent",
                            Some(binding),
                            true,
                            cancel,
                        )
                        .await
                        .map_err(|e| match e {
                            RoleLoadFailure::Model(f) => f,
                            RoleLoadFailure::Runtime(_) => fault(Cause::AdmissionDenied, ()),
                        })?;
                    if provider.as_ref() != Some(&sel.entry.provider_id) {
                        return Err(fault(Cause::ModelMismatch, ()));
                    }
                    let name = model.model_id().to_owned();
                    loaded = Some(model);
                    Ok(name)
                },
            )
            .await
            .map_err(Some)?;
            Some(loaded.ok_or_else(|| failure(Cause::ModelLoadFailed))?)
        } else {
            None
        };
        if cancel.is_cancelled() {
            return Err(failure(Cause::AdmissionDenied));
        }
        let turn = input
            .reissue_turn
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let checked = self.start(&turn, end).map_err(failure)?;
        #[cfg(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        ))]
        if let Some(model) = peer.as_ref()
            && let Some(send) =
                self.rt
                    .manual_sends
                    .take(&self.a, &self.item, &self.epoch, &checked)
        {
            let current = |renewal: &peer_runtime::model::AccountRenewal| {
                if cancel.is_cancelled()
                    || !send.connected()
                    || !self.current()
                    || self.rt.host.takeover_requested(&self.item.workspace_id)
                {
                    return false;
                }
                db::MatterKernelV10::open_live(&self.rt.data_home)
                    .ok()
                    .and_then(|k| {
                        self.read_at(&k, chrono::Utc::now().timestamp_millis(), Some(renewal))
                            .ok()
                    })
                    .is_some_and(|live| send.matches(&live))
            };
            self.renewal = model
                .prepare_manual_chat_login(cancel, &self.a.attempt_id, &current)
                .await
                .map_err(|_| failure(Cause::OauthFailed))?;
        }
        if !checked.isolated
            && (checked.matter.is_none() || peer.is_some() || checked.surface == "decision_gate")
        {
            use peer_project_agent::runner::{LogicalInputTurn, TurnEndKind};
            let worker_selection = self
                .rt
                .worker_selection_json(&self.item.workspace_id, cancel)
                .await;
            let verifier = self
                .rt
                .verifier_model(&self.item.workspace_id, cancel)
                .await;
            let token = LogicalInputTurn {
                fence: self.fence(chrono::Utc::now().timestamp_millis()),
                bot: &self.item.bot_id,
                logical: &self.item.key,
                claim: &self.a,
                turn: &turn,
                worker_selection,
            };
            let result = self
                .rt
                .host
                .run_logical_input_with_end(
                    token,
                    self.renewal.as_ref(),
                    peer.as_ref(),
                    verifier.as_ref(),
                    cancel,
                    Some(end),
                )
                .await
                .map_err(|error| {
                    end.failure_code(error.code);
                    None
                })?;
            if self.current() {
                self.rt
                    .promote_and_spawn_queued_workers(&self.item.workspace_id);
            }
            match &result.end {
                TurnEndKind::Yielded => self.turn_still_active = true,
                TurnEndKind::Failed { code } => end.failure_code(code),
                TurnEndKind::CircuitOpen => end.failure_code("CIRCUIT_OPEN"),
                _ => {}
            }
            // Non-Peer outcomes have already been fenced by run_logical_input.
            if checked.admission.binding.kind != RuntimeKind::Peer {
                return Ok(None);
            }
            return match result.end {
                TurnEndKind::ReplyCommitted { .. }
                | TurnEndKind::QuietSettled { .. }
                | TurnEndKind::Yielded
                | TurnEndKind::AwaitingChildren { .. }
                | TurnEndKind::UserStopped => Ok(None),
                TurnEndKind::Failed { code }
                    if code == "model_stream_incomplete"
                        || (result.tool_calls > 0 && code == "model_http_rejected") =>
                {
                    self.interrupted = Some(result.tool_calls);
                    Err(failure(Cause::Unknown))
                }
                TurnEndKind::Failed { code }
                    if result.tool_calls == 0 && code == "model_directory_isolation_required" =>
                {
                    Err(failure(Cause::OauthFailed))
                }
                TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen if result.tool_calls == 0 => {
                    Err(failure(Cause::Unknown))
                }
                _ => Err(None),
            };
        }
        let claim = db::InputTransport {
            workspace: self.item.workspace_id.clone(),
            bot: self.item.bot_id.clone(),
            logical: self.item.key.clone(),
            matter: checked.matter.clone(),
            attempt: self.a.attempt_id.clone(),
            turn,
            version: self.a.version,
            generation: self.writer.generation,
            lease_generation: self.a.lease_generation,
        };
        let authority = || {
            self.current()
                && self
                    .rt
                    .host
                    .revalidate_input(&self.item.workspace_id, &input.admission)
                    .is_ok()
        };
        vnext::input::execute_isolated(
            &self.rt.data_home,
            &checked,
            claim,
            peer.as_ref(),
            &authority,
            cancel,
        )
        .await
        .map(Some)
        .map_err(|cause| cause.map(|c| fault(c, ())))
    }
    // This callback runs after flight.release. The native runner may have
    // committed an exact end even if unwinding later returned an error.
    fn finish(self, now: i64, outcome: Outcome, mut end: db::MainChatEnd) -> vnext::Result<()> {
        if !self.current() {
            return Err(Error::StaleEpoch);
        }
        let ws = &self.item.workspace_id;
        let logical = &self.item.key;
        if !end.committed() && !self.turn_still_active {
            let outcome = if matches!(outcome, Ok(Some(_))) && self.read_current().is_err() {
                Err(None)
            } else {
                outcome
            };
            let actor = db::actor_for(&self.rt.data_home).map_err(|_| Error::InfraUnavailable)?;
            actor.with_kernel(true, |k| self.settle(k, now, outcome, &mut end))?;
        }
        let is_wake = self.was_autonomous_wake || self.a.input_id.starts_with("auto-wake:");
        let wake_finished = is_wake && end.committed();
        // A sealed wake may already have its independent, indexed reply.
        // This never re-runs the model or acknowledges an unproven result.
        let recovery = if wake_finished && end.needs_reconciliation() {
            db::actor_for(&self.rt.data_home)
                .map_err(|_| Error::InfraUnavailable)?
                .with_kernel(true, |k| {
                    k.restore_confirmed_reports(self.fence(now), &self.item.bot_id, logical)
                        .map(drop)
                })
        } else {
            Ok(())
        };
        let rt = Arc::clone(&self.rt);
        let (ws, logical) = (ws.clone(), logical.clone());
        // No model, writer loan or attempt keeper survives into the successor.
        drop(self);
        if let Some(decision) = end.into_decision() {
            crate::worker_delivery_rpc::publish_main_chat_advance(&rt, &ws, &logical, decision);
        }
        rt.emit_conversation_changed(&ws, Some(&logical));
        rt.emit_changed(vec![ws.clone()]);
        if wake_finished {
            rt.notify_due_work_and_wake(&ws);
        }
        recovery?;
        Ok(())
    }

    fn settle(
        &self,
        k: &mut db::MatterKernelV10,
        now: i64,
        outcome: Outcome,
        end: &mut db::MainChatEnd,
    ) -> db::Result<()> {
        let op = db::Operation {
            fence: self.fence(now),
            key: &format!("input-finish:{}", self.a.attempt_id),
        };
        let (version, transition);
        let failure;
        if let Some(sealed) = k.sealed_attempt_version(op.fence, &self.item.key, &self.a)? {
            version = sealed;
            transition = db::Transition::EffectUnknown;
        } else {
            version = self.a.version;
            transition = match outcome {
                Ok(Some(text)) => {
                    k.commit_turn_answer_with_end(
                        op,
                        &self.item.bot_id,
                        &self.item.key,
                        &self.a,
                        &text,
                        Some(end),
                    )?;
                    return Ok(());
                }
                Err(Some(f)) => {
                    end.failure_code(&format!("{:?}", f.cause));
                    let retry = f.default_retryable()
                        && !matches!(
                            f.cause,
                            Cause::ModelMismatch | Cause::BindingInvalid | Cause::OauthFailed
                        );
                    failure = f
                        .bind(
                            FailureSubjectV1::Attempt {
                                attempt_id: self.a.attempt_id.clone(),
                            },
                            None,
                            retry,
                            true,
                        )
                        .map_err(|_| db::Error::Invalid)?;
                    self.interrupted
                        .map_or(db::Transition::Failed(&failure), |n| {
                            db::Transition::Interrupted(&failure, n)
                        })
                }
                _ => db::Transition::LostExecution,
            };
        }
        k.transition_attempt_with_end(op, &self.a.attempt_id, version, transition, Some(end))?;
        Ok(())
    }
}
pub(super) fn claim(
    rt: Arc<ProjectHostRuntime>,
    k: &mut db::MatterKernelV10,
    item: db::DueItem,
    now: i64,
    cancel: CancellationToken,
    writer: db::WorkspaceWriterState,
    epoch: String,
) -> vnext::Result<Job> {
    let f = db::Fence {
        workspace: &item.workspace_id,
        owner: &writer.owner,
        generation: writer.generation,
        now,
    };
    let (head, target) = k
        .queued_target(&item.workspace_id, &item.bot_id, &item.key)?
        .ok_or(Error::Conflict)?;
    if let Some(m) = target
        && rt.host.is_candidate_review_active(&item.workspace_id, &m)
    {
        rt.host.preempt_candidate_review(&item.workspace_id, &m);
        return Err(Error::Conflict);
    }
    if let Some((id, admission)) =
        k.queued_foreground(&item.workspace_id, &item.bot_id, &item.key)?
        && id == head
        && admission.binding.kind == RuntimeKind::Peer
    {
        if matches!(
            peer_store::ModelConfigStore::new(&rt.data_home)
                .begin(Duration::ZERO, None)
                .and_then(|lock| lock.finish()),
            Err(peer_store::StoreError::LockBusy)
        ) {
            k.configuration_hold(f, &item.bot_id, &item.key, &head)?;
            rt.block_delivery(
                &item.workspace_id,
                InputDeliveryStage::Model,
                "config_lock_busy",
            );
            // Hold the scheduler slot, never a model or SQLite lease.
            return Ok(Box::pin(async move {
                tokio::select! {_=cancel.cancelled()=>{},_=tokio::time::sleep(Duration::from_secs(1))=>{}}
                Box::new(|_: &mut db::MatterKernelV10, _| Ok(())) as Commit
            }));
        }
        rt.clear_delivery_blocker(&item.workspace_id, &[InputDeliveryStage::Model]);
    }
    let a = k
        .claim_queued_attempt(
            db::Operation {
                fence: f,
                key: &uuid::Uuid::new_v4().to_string(),
            },
            &item.key,
            now + rt.host.input_lease_ms(),
            Some(&head),
        )?
        .ok_or(Error::Conflict)?;
    let _ = rt.take_user_stopped(&item.workspace_id);
    let _ = rt.take_steer_interrupt(&item.workspace_id);
    let mut end = db::MainChatEnd::new(f, &item.bot_id, &item.key, rt.owner_epoch(), &a);
    let mut turn = Turn {
        _lease: rt
            .host
            .keep_input_alive(f, &epoch, &a, &cancel)
            .map_err(|_| Error::Interrupted)?,
        rt: rt.clone(),
        item,
        writer,
        epoch,
        interrupted: None,
        renewal: None,
        turn_still_active: false,
        was_autonomous_wake: false,
        a,
    };
    rt.emit_conversation_changed(&turn.item.workspace_id, Some(&turn.item.key));
    let input = turn.read(k, now);
    let (send, receive) = oneshot::channel();
    rt.spawner
        .spawn(move |guard| {
            tokio::task::spawn_local(async move {
                let _guard = guard;
                let outcome = match input {
                    Ok(input) => turn.execute(input, &cancel, &mut end).await,
                    Err(code) => Err(Some(fault(code, ()))),
                };
                let _ = send.send((turn, outcome, end));
            });
        })
        .map_err(|_| Error::Interrupted)?;
    Ok(Box::pin(async move {
        let result = receive.await;
        let commit: Commit = Box::new(move |_, now| {
            // A lost runner leaves its own attempt fenced until lease expiry.
            // Restarting the scheduler here would abort other Bots’ live jobs.
            let Ok((turn, outcome, end)) = result else {
                return Ok(());
            };
            turn.finish(now, outcome, end)
        });
        commit
    }))
}
