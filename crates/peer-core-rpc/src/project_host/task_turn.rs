//! A task turn owns no chat and no resumable provider conversation. Only
//! the fenced lease can turn its output into a reply or a finalization.
use super::*;
use peer_project_agent::vnext::{
    self, Result as TurnResult, VNextError as Error, authority as auth,
    context::{Source, Target, digest},
    host::{Breaker, Reply, TaskTurn, fault, finish_turn},
    scheduler::{Commit, Job},
};
use peer_protocol::{
    LocalAccessLevel,
    runtime_harness::{RuntimeBinding, RuntimeKind},
};
use peer_store::matter::v10 as db;

enum TaskOutput {
    Text(String),
    Decision(Value),
}
struct LiveSource {
    rt: Arc<ProjectHostRuntime>,
    bot: String,
}
impl LiveSource {
    fn binding(&self, w: &str) -> TurnResult<(RuntimeBinding, u64, String, auth::Access)> {
        let p = self
            .rt
            .host
            .profiles()
            .read_strict(w)
            .map_err(|_| Error::Retryable)?
            .filter(|p| {
                p.is_active()
                    && p.workspace_id == w
                    && p.registration_id.as_ref() == Some(&self.bot)
            })
            .ok_or(Error::PermissionDenied)?;
        let policy = PolicyStore::new(&self.rt.data_home)
            .read_existing(w)
            .map_err(|_| Error::PermissionDenied)?;
        if policy.workspace_id != w
            || p.agent_conversation_id.as_deref() != Some(&policy.conversation_id)
        {
            return Err(Error::PermissionDenied);
        }
        let access = match policy.access_level {
            LocalAccessLevel::SessionLocal => auth::Access::SessionLocal,
            LocalAccessLevel::FullLocal => auth::Access::FullLocal,
            _ => auth::Access::Read,
        };
        let k = db::MatterKernelV10::open_live(&self.rt.data_home)?;
        let l = k
            .logical_for_bot(w, &self.bot)?
            .ok_or(Error::PermissionDenied)?;
        let head = k.foreground_head(w, &self.bot, &l)?;
        let binding = head
            .runtime
            .map(|r| r.binding)
            .or(p.runtime_binding)
            .unwrap_or_default();
        let identity =
            digest(json!([binding, p.model_policy, self.bot, head.generation]).to_string());
        Ok((binding, policy.revision, identity, access))
    }
}
impl Source for LiveSource {
    fn runtime_policy(&self, t: Target<'_>, _: &Value) -> TurnResult<(String, u64)> {
        let (_, version, identity, _) = self.binding(t.workspace)?;
        Ok((identity, version))
    }
    fn read(&self, t: Target<'_>, id: &str) -> TurnResult<Vec<u8>> {
        let slice = peer_store::MatterFiles::new(self.rt.data_home.clone())
            .read_artifact_slice(t.run.matter, id, 0, peer_store::MAX_MATTER_ARTIFACT_BYTES)
            .map_err(|_| Error::SourceMissing)?;
        if slice.total_bytes != slice.bytes.len() as u64 {
            return Err(Error::SourceMissing);
        }
        Ok(slice.bytes)
    }
}
enum Subject {
    Mail(db::MailRecord),
    Gate(db::GateLease),
}
struct Claimed {
    source: LiveSource,
    epoch: String,
    run: db::RunRecord,
    subject: Subject,
    writer: db::WorkspaceWriterState,
}
fn audit(e: auth::AuthorizationEvidence) {
    stderr_line(format_args!(
        "task authorization capability={} allowed={} subject={}",
        e.capability, e.allowed, e.subject_digest
    ));
}
impl Claimed {
    fn mail(&self) -> Option<&db::MailRecord> {
        match &self.subject {
            Subject::Mail(m) => Some(m),
            Subject::Gate(_) => None,
        }
    }
    fn question(&self) -> bool {
        self.mail().is_some_and(|m| m.kind == "question")
    }

    fn target(&self) -> Target<'_> {
        Target {
            workspace: &self.run.scope,
            run: db::Run {
                matter: &self.run.matter_id,
                run: &self.run.run_id,
                epoch: self.run.epoch,
                version: self.run.version,
            },
            mail_seq: self.mail().map(|m| m.seq),
        }
    }
    fn lease(&self) -> TurnResult<db::Lease<'_>> {
        let mail = self.mail().ok_or(Error::PermissionDenied)?;
        Ok(db::Lease {
            seq: mail.seq,
            owner: &self.writer.owner,
            generation: mail.lease_generation,
            version: mail.version,
        })
    }
    fn request<'a>(
        &'a self,
        now: i64,
        answer: Option<&'a str>,
    ) -> TurnResult<auth::AuthorizationRequest<'a>> {
        let r = self.target().run;
        let (_, _, _, access) = self.source.binding(&self.run.scope)?;
        let action = if answer.is_some() {
            auth::Action::AnswerWorker {
                question_seq: self.lease()?.seq,
            }
        } else {
            auth::Action::ReadMatter
        };
        Ok(auth::AuthorizationRequest {
            principal_workspace_id: &self.run.scope,
            principal_bot_id: &self.source.bot,
            caller_kind: auth::CallerKind::BackgroundTaskTurn {
                frozen_matter_id: r.matter,
                frozen_run_id: r.run,
                frozen_epoch: r.epoch,
            },
            action,
            grant: auth::Grant {
                capability: action.capability(),
                resource_scope: r.matter,
                expires_at_ms: match &self.subject {
                    Subject::Gate(g) => g.until,
                    Subject::Mail(m) => m.lease_until.ok_or(Error::StaleEpoch)?,
                },
                revoked: false,
                access,
            },
            policy_allowed: !matches!(access, auth::Access::Read)
                || (answer.is_none()
                    && !matches!(&self.subject,Subject::Gate(g) if g.worker_question)),
            now_ms: now,
            target: r,
            session_id: &self.run.session_id,
            attempt_no: self.run.attempt_no,
            claim: if let Some(key) = answer {
                Some(auth::Claim {
                    lease: self.lease()?,
                    operation_key: key,
                })
            } else {
                None
            },
            new_worktree: false,
        })
    }
    fn commit(
        &self,
        k: &mut db::MatterKernelV10,
        turn: &TaskTurn,
        now: i64,
        outcome: Result<TaskOutput, Option<FailureFacts>>,
    ) -> TurnResult<()> {
        let rt = &self.source.rt;
        let scope = &self.run.scope;
        if !rt.is_enabled() || !rt.host.holds_lease_generation(scope, &self.epoch) {
            return Err(Error::StaleEpoch);
        }
        let key = match &self.subject {
            Subject::Gate(g) => format!("gate-turn:{}:{}:{}", g.gate, g.gate_version, g.generation),
            Subject::Mail(m) => format!(
                "task:{}:{}:{}:{}",
                self.run.run_id, self.run.epoch, m.seq, m.lease_generation
            ),
        };
        let op = db::Operation {
            key: &key,
            fence: db::Fence {
                workspace: scope,
                owner: &self.writer.owner,
                generation: self.writer.generation,
                now,
            },
        };
        let t = self.target();
        let authorized = self
            .request(now, None)
            .and_then(|req| auth::authorize(k, req, audit));
        if let Subject::Gate(g) = &self.subject {
            if g.worker_question {
                if authorized.is_err() {
                    let release_key = format!(
                        "gate-release:{}:{}:{}:{}",
                        g.gate,
                        g.gate_version,
                        g.generation,
                        uuid::Uuid::new_v4()
                    );
                    let release_op = db::Operation {
                        key: &release_key,
                        fence: op.fence,
                    };
                    let _ = k.release_gate_claim(release_op, g, 30_000);
                    rt.emit_changed(vec![scope.clone()]);
                    return Ok(());
                }
                let result = outcome.ok().and_then(|o| match o {
                    TaskOutput::Text(t) => Some(t),
                    _ => None,
                });
                k.finish_gate_turn(op, g, result.as_deref())?;
                rt.emit_changed(vec![scope.clone()]);
                return Ok(());
            }
            if matches!(&outcome, Err(Some(_))) {
                k.fail_gate_turn(op, g, false)?;
                rt.emit_changed(vec![scope.clone()]);
                return Ok(());
            }
            let result = outcome
                .ok()
                .and_then(|o| match o {
                    TaskOutput::Text(t) => Some(t),
                    _ => None,
                })
                .filter(|_| {
                    authorized.is_ok() && turn.context().revalidate(k, t, &self.source, now).is_ok()
                });
            k.finish_gate_turn(op, g, result.as_deref())?;
            rt.emit_changed(vec![scope.clone()]);
            return Ok(());
        }
        authorized?;
        if self.question() {
            match outcome {
                Ok(command) => {
                    let mut req = self.request(now, Some(&key))?;
                    let body = match command {
                        TaskOutput::Text(text) => json!({"answer":text}),
                        TaskOutput::Decision(args) => {
                            req.action = auth::Action::EmitDecisionGate;
                            req.grant.capability = req.action.capability();
                            args
                        }
                    };
                    turn.answer(k, req, &self.source, &body, audit)?;
                }
                Err(f) => {
                    k.fail_question_turn(op, t.run, self.lease()?, f.is_none())?;
                }
            }
        } else {
            let parsed;
            let reply = match &outcome {
                Ok(TaskOutput::Decision(_)) => return Err(Error::PermissionDenied),
                Ok(TaskOutput::Text(text)) => {
                    parsed = peer_project_agent::parse_quiet_reply(text);
                    let visible = parsed.leading_text.trim();
                    if visible.is_empty() {
                        Reply::NoReply
                    } else {
                        Reply::Summary(visible)
                    }
                }
                Err(None) => Reply::Unknown,
                Err(Some(f)) => Reply::Failed(
                    *f,
                    Breaker {
                        provider: &turn.context().identity.runtime_identity,
                        generation: self.writer.generation,
                    },
                ),
            };
            finish_turn(k, op, t, turn.context(), &self.source, reply)?;
        }
        rt.emit_changed(vec![scope.clone()]);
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
) -> TurnResult<Job> {
    let source = LiveSource {
        rt: rt.clone(),
        bot: item.bot_id,
    };
    let (binding, _, _, _) = source.binding(&item.workspace_id)?;
    let owner = writer.owner.clone();
    let f = db::Fence {
        workspace: &item.workspace_id,
        owner: &owner,
        generation: writer.generation,
        now,
    };
    let op = db::Operation {
        key: &uuid::Uuid::new_v4().to_string(),
        fence: f,
    };
    let until = now.checked_add(120000).ok_or(Error::Conflict)?;
    let (run, subject, claimed_gate) = if item.kind == db::DueKind::Gate {
        let Some(g) = k.claim_gate(op, &source.bot, &item.key, until)? else {
            rt.emit_changed(vec![item.workspace_id]);
            return Ok(Box::pin(async {
                let commit: Commit = Box::new(|_, _| Ok(()));
                commit
            }));
        };
        let snap = match k.read_task_turn_context(f.workspace, &g.matter, &g.run, g.epoch, None, 0)
        {
            Ok(snap) => snap,
            Err(err) => {
                release_claimed_gate(k, f, &g, 2_000);
                return Err(err.into());
            }
        };
        (snap.authority.run, Subject::Gate(g.clone()), Some(g))
    } else {
        let snap = k.claim_task_turn(op, &source.bot, &item.key, until)?;
        (
            snap.authority.run,
            Subject::Mail(snap.target.ok_or(Error::SourceMissing)?),
            None,
        )
    };
    let task = Claimed {
        source,
        epoch,
        run,
        subject,
        writer,
    };
    let rules = match &task.subject {
        Subject::Gate(_) => peer_project_agent::system_context::gate_turn_rules(),
        Subject::Mail(_) => peer_project_agent::system_context::task_turn_rules(task.question()),
    };
    let freeze_req = match task.request(now, None) {
        Ok(req) => req,
        Err(err) => {
            if let Some(g) = claimed_gate.as_ref() {
                let backoff = if matches!(err, Error::PermissionDenied) {
                    30_000
                } else {
                    2_000
                };
                release_claimed_gate(k, f, g, backoff);
            }
            return Err(err);
        }
    };
    let turn = match TaskTurn::freeze(
        k,
        freeze_req,
        task.target(),
        &task.source,
        rules,
        32768,
        audit,
    ) {
        Ok(turn) => turn,
        Err(err) => {
            if let Some(g) = claimed_gate.as_ref() {
                let backoff = if matches!(err, Error::PermissionDenied) {
                    30_000
                } else {
                    2_000
                };
                release_claimed_gate(k, f, g, backoff);
            }
            return Err(err);
        }
    };
    if let Subject::Gate(g) = &task.subject {
        let facts = match turn
            .context()
            .untrusted_facts
            .first()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
        {
            Some(facts) => facts,
            None => {
                release_claimed_gate(k, f, g, 2_000);
                return Err(Error::SourceMissing);
            }
        };
        if facts[0][0] != g.gate {
            release_claimed_gate(k, f, g, 2_000);
            return Err(Error::StaleEpoch);
        }
        // For worker_question_gates, finish_gate_turn deterministically delivers the
        // owner's recorded answer directly into worker_mailbox without using model prose.
        // Skipping the throwaway LLM call avoids transient model failures and revalidate races.
        if g.worker_question {
            return Ok(Box::pin(async move {
                let commit: Commit = Box::new(move |k, now| {
                    task.commit(k, &turn, now, Ok(TaskOutput::Text("owner_decision".into())))
                });
                commit
            }));
        }
    }
    let permit =
        match rt
            .host
            .try_claim_candidate_review(&task.run.scope, &task.run.matter_id, &cancel)
        {
            Some(permit) => permit,
            None => {
                if let Some(g) = claimed_gate.as_ref() {
                    release_claimed_gate(k, f, g, 2_000);
                }
                return Err(Error::Interrupted);
            }
        };
    let cancel = permit.cancel_token().clone();
    let attempt = permit.turn_id().to_owned();
    let guard = TaskTurnGuard {
        runtime: rt.clone(),
        permit: Some(permit),
    };
    let (send, receive) = tokio::sync::oneshot::channel();
    let workspace = task.run.scope.clone();
    let history = json!({"messages":[{"role":"user","content":json!(turn.context().untrusted_facts).to_string()}]});
    let runtime = rt.clone();
    let id = &turn.context().identity;
    let logical = id.logical_conversation_id.clone();
    let frozen = (id.runtime_identity.clone(), id.permission_version);
    let lease_epoch = task.epoch.clone();
    let bot = task.source.bot.clone();
    let claim = match &task.subject {
        Subject::Gate(g) => db::TransportClaim::Gate(db::GateTransport {
            workspace: workspace.clone(),
            bot: bot.clone(),
            generation: task.writer.generation,
            lease: g.clone(),
            attempt,
        }),
        Subject::Mail(mail) => db::TransportClaim::Mail(db::TaskTransport {
            workspace: workspace.clone(),
            bot: task.source.bot.clone(),
            matter: task.run.matter_id.clone(),
            run: task.run.run_id.clone(),
            epoch: task.run.epoch,
            version: task.run.version,
            seq: mail.seq,
            generation: task.writer.generation,
            lease_generation: mail.lease_generation,
            attempt,
        }),
    };
    let question = task.question();
    if rt
        .spawner
        .spawn(move |guard| {
            tokio::task::spawn_local(async move {
                let _guard = guard;
                let result = if binding.kind == RuntimeKind::Peer {
                    runtime
                        .generate_task_reply(
                            &workspace, &binding, rules, &history, &cancel, question,
                        )
                        .await
                        .map_err(Some)
                } else {
                    use peer_runtime::harness::task::{TaskFailure, TaskRequest};
                    let live = LiveSource {
                        rt: runtime.clone(),
                        bot,
                    };
                    let authority = || {
                        runtime.is_enabled()
                            && runtime
                                .host
                                .holds_lease_generation(&workspace, &lease_epoch)
                            && live
                                .binding(&workspace)
                                .is_ok_and(|(_, version, identity, _)| {
                                    identity == frozen.0 && version == frozen.1
                                })
                    };
                    let prompt =
                        peer_project_agent::system_context::external_task_prompt(rules, &history);
                    let profile = runtime.host.profiles().read(&workspace);
                    let selection = peer_runtime::model_catalog::resolve_harness_model(
                        &runtime.data_home,
                        "project_agent",
                        profile.as_ref().and_then(|p| p.model_policy.as_ref()),
                        &binding,
                    )
                    .ok();
                    let request = TaskRequest {
                        home: &runtime.data_home,
                        logical: &logical,
                        claim,
                        binding: &binding,
                        model_selection: selection.as_ref().map(|s| &s.selection),
                        prompt: &prompt,
                        authority: &authority,
                    };
                    let local = cancel.child_token();
                    let limit = if binding.kind == RuntimeKind::Acp {
                        runtime.host.runner().acp_task_deadline()
                    } else {
                        Duration::from_secs(85)
                    };
                    match tokio::time::timeout(limit, request.execute(&local)).await {
                        Ok(Ok(text)) => Ok(TaskOutput::Text(text)),
                        Ok(Err(TaskFailure::Unavailable)) => {
                            Err(Some(fault(Cause::AdmissionDenied, ())))
                        }
                        Ok(Err(TaskFailure::Failed)) => {
                            Err(Some(fault(Cause::HelperInvalidReply, ())))
                        }
                        _ => {
                            local.cancel();
                            Err(None)
                        }
                    }
                };
                let _ = send.send(result);
            });
        })
        .is_err()
    {
        if let Some(g) = claimed_gate.as_ref() {
            release_claimed_gate(k, f, g, 2_000);
        }
        return Err(Error::Interrupted);
    }
    Ok(Box::pin(async move {
        let outcome = receive.await.unwrap_or(Err(None));
        let commit: Commit = Box::new(move |k, now| {
            let _guard = guard;
            task.commit(k, &turn, now, outcome)
        });
        commit
    }))
}

fn release_claimed_gate(
    k: &mut db::MatterKernelV10,
    fence: db::Fence<'_>,
    g: &db::GateLease,
    backoff_ms: i64,
) {
    let key = format!(
        "gate-release:{}:{}:{}:{}",
        g.gate,
        g.gate_version,
        g.generation,
        uuid::Uuid::new_v4()
    );
    let _ = k.release_gate_claim(db::Operation { key: &key, fence }, g, backoff_ms);
}
impl ProjectHostRuntime {
    async fn generate_task_reply(
        &self,
        w: &str,
        binding: &RuntimeBinding,
        rules: &str,
        history: &Value,
        cancel: &CancellationToken,
        question: bool,
    ) -> Result<TaskOutput, FailureFacts> {
        let mut prepared = None;
        let expected = binding.model.as_deref().unwrap_or("policy");
        vnext::host::prepare(cancel.clone(), MODEL_PREPARATION_TIMEOUT, expected, async {
            let (model, _) = self
                .prepare_role_model(w, "project_agent", Some(binding), true, cancel)
                .await
                .map_err(|e| match e {
                    RoleLoadFailure::Model(f) => f,
                    RoleLoadFailure::Runtime(_) => fault(Cause::AdmissionDenied, ()),
                })?;
            let name = if binding.model.is_some() {
                model.model_id().to_owned()
            } else {
                "policy".to_owned()
            };
            prepared = Some(model);
            Ok(name)
        })
        .await?;
        let model = prepared.ok_or_else(|| fault(Cause::ModelLoadFailed, ()))?;
        let projection = question
            .then(auth::question::projection)
            .transpose()
            .map_err(|_| fault(Cause::AdmissionDenied, ()))?;
        let tools = projection
            .as_ref()
            .map(|p| p.definitions())
            .unwrap_or_else(|| json!([]));
        let answer = tokio::time::timeout(
            Duration::from_secs(60),
            model.turn(rules, history, &tools, cancel),
        )
        .await
        .map_err(|_| fault(Cause::PreparationTimeout, ()))?
        .map_err(|_| fault(Cause::ModelLoadFailed, ()))?;
        let text = answer.content.trim();
        if let [call] = answer.calls.as_slice()
            && let Some(projected) = projection
        {
            let args = &call.arguments;
            let invalid = || fault(Cause::HelperInvalidReply, ());
            if args.as_object().is_none_or(|a| a.len() != 1) || args.to_string().len() > 16384 {
                return Err(invalid());
            }
            return match projected.capability(&call.name) {
                Some("answer_worker") => Ok(TaskOutput::Text(
                    args["answer"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(invalid)?
                        .to_owned(),
                )),
                Some("emit_decision_gate")
                    if args["questions"].as_array().is_some_and(|q| q.len() == 1) =>
                {
                    Ok(TaskOutput::Decision(args.clone()))
                }
                _ => Err(invalid()),
            };
        }
        if !answer.calls.is_empty() || text.is_empty() || text.len() > 16384 {
            return Err(fault(Cause::HelperInvalidReply, ()));
        }
        Ok(TaskOutput::Text(text.to_owned()))
    }
}
