//! A failed input retains its original provider even after a context reset.
//! Native sessions, tools, history and drafts never cross the admission boundary.
use super::*;
use peer_project_agent::{
    system_context,
    vnext::{
        self, VNextError as Error,
        host::{fault, prepare},
        scheduler::{Commit, Job},
    },
};
use peer_protocol::{projection::FailureSubjectV1, runtime_harness::RuntimeKind};
use peer_runtime::harness::task::{TaskFailure, TaskRequest};
use peer_store::matter::v10 as db;

struct Turn {
    rt: Arc<ProjectHostRuntime>,
    item: db::DueItem,
    writer: db::WorkspaceWriterState,
    epoch: String,
    a: db::ClaimedTurnAttempt,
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
        if !self.current() {
            return Err(Cause::AdmissionDenied);
        }
        let input = k
            .claimed_input(self.fence(now), &self.item.bot_id, &self.item.key, &self.a)
            .map_err(|_| Cause::BindingInvalid)?
            .ok_or(Cause::BindingInvalid)?;
        self.rt
            .host
            .revalidate_input(&self.item.workspace_id, &input.admission)?;
        Ok(input)
    }
    fn start(&mut self, turn: &str) -> Result<db::ClaimedInput, Cause> {
        let mut k = db::MatterKernelV10::open_live(&self.rt.data_home)
            .map_err(|_| Cause::AdmissionDenied)?;
        let now = chrono::Utc::now().timestamp_millis();
        let input = self.read(&k, now)?;
        k.transition_attempt(
            db::Operation {
                key: &format!("start:{}", self.a.attempt_id),
                fence: self.fence(now),
            },
            &self.a.attempt_id,
            self.a.version,
            db::Transition::Running(turn),
        )
        .map_err(|_| Cause::AdmissionDenied)?;
        self.a.version += 1;
        Ok(input)
    }
    async fn execute(&mut self, input: db::ClaimedInput, cancel: &CancellationToken) -> Outcome {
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
        let turn = uuid::Uuid::new_v4().to_string();
        let checked = self.start(&turn).map_err(failure)?;
        if checked.matter.is_none() && !checked.isolated {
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
                .run_logical_input(token, peer.as_ref(), verifier.as_ref(), cancel)
                .await
                .map_err(|_| None)?;
            return match result.end {
                TurnEndKind::ReplyCommitted { .. } => Ok(None),
                TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen if result.tool_calls == 0 => {
                    Err(failure(Cause::HelperInvalidReply))
                }
                _ => Err(None),
            };
        }
        let rules = system_context::isolated_input_rules();
        let history = json!({"messages":[{"role":"user","content":checked.text}]});
        if let Some(model) = peer {
            let response = tokio::time::timeout(
                Duration::from_secs(60),
                model.turn(rules, &history, &json!([]), cancel),
            )
            .await
            .map_err(|_| None)?
            .map_err(|_| failure(Cause::ModelLoadFailed))?;
            let text = response.content.trim();
            if !response.calls.is_empty() || text.is_empty() || text.len() > 200_000 {
                return Err(failure(Cause::HelperInvalidReply));
            }
            return Ok(Some(text.to_owned()));
        }
        let claim = db::InputTransport {
            workspace: self.item.workspace_id.clone(),
            bot: self.item.bot_id.clone(),
            logical: self.item.key.clone(),
            matter: checked.matter,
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
        let prompt = system_context::external_task_prompt(rules, &history);
        let req = TaskRequest {
            home: &self.rt.data_home,
            logical: &self.item.key,
            claim: db::TransportClaim::Input(claim),
            binding,
            model_selection: None,
            prompt: &prompt,
            authority: &authority,
        };
        let local = cancel.child_token();
        match tokio::time::timeout(Duration::from_secs(85), req.execute(&local)).await {
            Ok(Ok(text)) => Ok(Some(text)),
            Ok(Err(TaskFailure::Unavailable)) => Err(failure(Cause::AdmissionDenied)),
            Ok(Err(TaskFailure::Failed)) => Err(failure(Cause::HelperInvalidReply)),
            _ => {
                local.cancel();
                Err(None)
            }
        }
    }
    fn finish(self, k: &mut db::MatterKernelV10, now: i64, outcome: Outcome) -> vnext::Result<()> {
        if !self.current() {
            return Err(Error::StaleEpoch);
        }
        let key = format!("input-finish:{}", self.a.attempt_id);
        let op = db::Operation {
            fence: self.fence(now),
            key: &key,
        };
        match outcome {
            Ok(None) => {}
            _ if let Some(version) =
                k.sealed_attempt_version(op.fence, &self.item.key, &self.a)? =>
            {
                k.transition_attempt(
                    op,
                    &self.a.attempt_id,
                    version,
                    db::Transition::EffectUnknown,
                )?;
            }
            Ok(Some(text)) if self.read(k, now).is_ok() => {
                k.commit_turn_answer(op, &self.item.bot_id, &self.item.key, &self.a, &text)?;
            }
            Err(Some(f)) => {
                let retry = f.default_retryable() && f.cause != Cause::ModelMismatch;
                let failure = f
                    .bind(
                        FailureSubjectV1::Attempt {
                            attempt_id: self.a.attempt_id.clone(),
                        },
                        None,
                        retry,
                        true,
                    )
                    .map_err(|_| Error::Incompatible)?;
                k.transition_attempt(
                    op,
                    &self.a.attempt_id,
                    self.a.version,
                    db::Transition::Failed(&failure),
                )?;
            }
            _ => {
                k.transition_attempt(
                    op,
                    &self.a.attempt_id,
                    self.a.version,
                    db::Transition::EffectUnknown,
                )?;
            }
        }
        self.rt
            .emit_conversation_changed(&self.item.workspace_id, None);
        self.rt.emit_changed(vec![self.item.workspace_id]);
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
    let a = k
        .claim_next_due_input(
            db::Operation {
                fence: f,
                key: &uuid::Uuid::new_v4().to_string(),
            },
            &item.key,
            now + 120_000,
        )?
        .ok_or(Error::Conflict)?;
    let mut turn = Turn {
        rt: rt.clone(),
        item,
        writer,
        epoch,
        a,
    };
    let input = turn.read(k, now);
    let (send, receive) = oneshot::channel();
    rt.spawner
        .spawn(move |guard| {
            tokio::task::spawn_local(async move {
                let _guard = guard;
                let outcome = match input {
                    Ok(input) => turn.execute(input, &cancel).await,
                    Err(code) => Err(Some(fault(code, ()))),
                };
                let _ = send.send((turn, outcome));
            });
        })
        .map_err(|_| Error::Interrupted)?;
    Ok(Box::pin(async move {
        let result = receive.await;
        let commit: Commit = Box::new(move |k, now| {
            let (turn, outcome) = result.map_err(|_| Error::Interrupted)?;
            turn.finish(k, now, outcome)
        });
        commit
    }))
}
