use super::store_wake::StoreWake;
use super::{MODEL_PREPARATION_TIMEOUT, ProjectHostRuntime};
use chrono::Utc;
use peer_project_agent::{
    TurnEndKind,
    host::IsolatedBotTurn,
    pages::PageService,
    routines::{ClaimedRoutine, RoutineService},
    runner::IsolatedBotContext,
};
use peer_protocol::{
    pages::PageUpdated,
    routine::{RoutineOutputMode, RoutineRun, RoutineRunStatus, RoutineTargetKind},
};
use peer_runtime::{
    CancellationToken,
    background_deadline::{BackgroundDeadline, UNATTENDED_TIMEOUT},
    session_host::LocalPermissionDecision,
};
use serde_json::{Value, json};
use std::{cell::RefCell, path::Path, sync::Arc, time::Duration};
use tokio::sync::Notify;

struct RoutineExecution {
    run: RefCell<RoutineRun>,
    page: RefCell<Option<PageUpdated>>,
}

tokio::task_local! {
    static CURRENT_ROUTINE: RoutineExecution;
}

pub(super) fn observe_page(update: &PageUpdated) {
    let _ = CURRENT_ROUTINE.try_with(|active| active.page.replace(Some(update.clone())));
}

pub(super) fn bind_speaker(home: &Path, conversation: &str) -> bool {
    CURRENT_ROUTINE
        .try_with(|active| {
            let mut run = active.run.borrow_mut();
            run.conversation_id = Some(conversation.into());
            RoutineService::new(home)
                .transition(&run, Utc::now())
                .is_ok()
        })
        .unwrap_or(false)
}

pub(super) fn notification() -> Option<peer_contract::events::RoutineNotice> {
    CURRENT_ROUTINE
        .try_with(|active| {
            let run = active.run.borrow();
            peer_contract::events::RoutineNotice {
                r#type: None,
                routine_id: Some(run.routine_id.clone()),
                revision: Some(run.definition_revision),
                globally_paused: None,
                run_id: None,
                status: None,
            }
        })
        .ok()
}

pub(super) fn observe_approval(
    home: &Path,
    approval: &Value,
    decision: Option<LocalPermissionDecision>,
) -> bool {
    CURRENT_ROUTINE
        .try_with(|active| {
            let mut run = active.run.borrow_mut();
            if run.conversation_id.as_deref() != approval["conversationId"].as_str() {
                return false;
            }
            run.approval_id = approval["approvalId"].as_str().map(str::to_owned);
            run.status = if decision.is_none() {
                RoutineRunStatus::WaitingPermission
            } else {
                RoutineRunStatus::Running
            };
            if decision
                .as_ref()
                .is_some_and(|decision| matches!(decision, LocalPermissionDecision::Deny))
            {
                run.reason = Some("ROUTINE_PERMISSION_DENIED".into());
            }
            RoutineService::new(home)
                .transition(&run, Utc::now())
                .is_ok()
        })
        .unwrap_or(true)
}

impl ProjectHostRuntime {
    pub(super) async fn publish_group_routine_question(&self, waiting: bool) {
        if let Ok(run) = CURRENT_ROUTINE.try_with(|active| {
            let mut run = active.run.borrow_mut();
            run.status = if waiting {
                RoutineRunStatus::WaitingUser
            } else {
                RoutineRunStatus::Running
            };
            run.clone()
        }) {
            self.publish_routine(&RoutineService::new(&self.data_home), &run)
                .await;
        }
    }

    pub(crate) fn cancel_routine(&self, id: &str) {
        if let Ok(active) = self.active_routines.lock()
            && let Some(cancel) = active.get(id)
        {
            cancel.cancel();
        }
    }
    pub(crate) fn set_routine_timeout(&self, timeout: Duration) {
        let _ = self.routine_timeout.set(timeout);
    }
    pub(crate) fn set_routine_clock(&self, clock: crate::server::RoutineClock) {
        let _ = self.routine_clock.set(clock);
    }

    pub(crate) fn routine_now(&self) -> chrono::DateTime<Utc> {
        self.routine_clock
            .get()
            .map_or_else(Utc::now, |clock| clock())
    }
    pub(crate) fn bind_routine_tools(self: &Arc<Self>, wake: Arc<Notify>) {
        let owner = Arc::downgrade(self);
        let clock = Arc::new(move || {
            owner
                .upgrade()
                .map_or_else(Utc::now, |owner| owner.routine_now())
        });
        let peer = self.peer.clone();
        let spawner = self.spawner.clone();
        let changed = Arc::new(move |id, revision| {
            wake.notify_one();
            let peer = peer.clone();
            spawner.spawn_send(async move {
                let _ = peer
                    .emit::<peer_contract::registry::RoutineChanged>(
                        peer_contract::events::RoutineNotice {
                            r#type: None,
                            routine_id: Some(id),
                            revision: Some(revision),
                            globally_paused: None,
                            run_id: None,
                            status: None,
                        },
                    )
                    .await;
            });
        });
        self.host.runner().set_routine_tool_hooks(clock, changed);
    }

    pub(crate) fn start_routines(self: &Arc<Self>, wake: Arc<Notify>) {
        let runtime = Arc::clone(self);
        let shutdown = self.peer.shutdown_child_token();
        self.spawner.spawn_send(async move {
            let service = RoutineService::new(&runtime.data_home);
            if let Err(error) = service.recover() {
                super::stderr_line(format_args!("routine recovery: {}", error.code));
                return;
            }
            let mut watch = StoreWake::new(&runtime.data_home.join("routines/routines.sqlite"));
            loop {
                if shutdown.is_cancelled() {
                    break;
                }
                let now = runtime.routine_now();
                let mut delay = match service.claim_due(now) {
                    Ok(batch) => {
                        for job in batch.jobs {
                            runtime.dispatch_routine(job);
                        }
                        for (id, revision) in batch.changed {
                            let _ = runtime
                                .peer
                                .emit::<peer_contract::registry::RoutineChanged>(
                                    peer_contract::events::RoutineNotice {
                                        r#type: None,
                                        routine_id: Some(id),
                                        revision: Some(revision),
                                        globally_paused: None,
                                        run_id: None,
                                        status: None,
                                    },
                                )
                                .await;
                        }
                        batch.next_check
                    }
                    Err(error) => {
                        super::stderr_line(format_args!("routine due admission: {}", error.code));
                        Some(Duration::from_secs(5))
                    }
                };
                match service.claim_queued(now) {
                    Ok(jobs) => {
                        for job in jobs {
                            runtime.dispatch_routine(job);
                        }
                    }
                    Err(error) => {
                        delay = Some(
                            delay
                                .unwrap_or(Duration::from_secs(5))
                                .min(Duration::from_secs(5)),
                        );
                        super::stderr_line(format_args!("routine queue admission: {}", error.code))
                    }
                }
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = wake.notified() => (),
                    _ = StoreWake::wait(&mut watch, Duration::from_secs(30)) => (),
                    _ = async { match delay {
                        Some(duration) => tokio::time::sleep(duration).await,
                        None => std::future::pending().await,
                    }} => (),
                }
            }
        });
    }

    fn dispatch_routine(self: &Arc<Self>, job: ClaimedRoutine) {
        let runtime = Arc::clone(self);
        let id = job.run.id.clone();
        let cancel = self.peer.shutdown_child_token();
        let Ok(mut active) = self.active_routines.lock() else {
            return;
        };
        active.insert(id.clone(), cancel.clone());
        drop(active);
        let running_id = id.clone();
        if self
            .spawner
            .spawn(move |guard| {
                tokio::task::spawn_local(async move {
                    let _guard = guard;
                    runtime.execute_routine(job, cancel).await;
                    if let Ok(mut active) = runtime.active_routines.lock() {
                        active.remove(&running_id);
                    }
                });
            })
            .is_err()
            && let Ok(mut active) = self.active_routines.lock()
        {
            active.remove(&id);
        }
    }

    async fn execute_routine(self: &Arc<Self>, job: ClaimedRoutine, cancel: CancellationToken) {
        if job.routine.definition.target_kind == RoutineTargetKind::GroupChat {
            self.execute_group_routine(job, cancel).await;
            return;
        }
        let legacy = job.legacy;
        let service = RoutineService::new(&self.data_home);
        let definition = job.routine.definition;
        let mut run = job.run;
        let owner = definition.target_id.clone();
        let lock = self.workspace_lock(&owner);
        let manual = run
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot["manual"] == true);
        let _workspace = if manual {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    run.status = RoutineRunStatus::Cancelled;
                    self.publish_routine(&service, &run).await;
                    return;
                }
                guard = lock.lock() => guard,
            }
        } else if let Ok(guard) = lock.try_lock() {
            guard
        } else {
            run.status = RoutineRunStatus::Skipped;
            run.reason = Some("ROUTINE_TARGET_BUSY".into());
            self.publish_routine(&service, &run).await;
            return;
        };
        if let Err(error) = service.revalidate_run(&run) {
            run.status = RoutineRunStatus::Blocked;
            run.reason = Some(error.code.into());
            self.publish_routine(&service, &run).await;
            return;
        }
        let mut prompt = definition.prompt;
        let expected_page = if definition.output_mode == RoutineOutputMode::UpdatePage {
            let page = definition.target_page_id.as_deref().unwrap_or("");
            let revision = PageService::new(&self.data_home, Some(&owner))
                .request("get", json!({"pageId":page}))
                .ok()
                .and_then(|(result, _)| result["record"]["revision"].as_u64());
            let Some(revision) = revision else {
                run.status = RoutineRunStatus::Blocked;
                run.reason = Some("ROUTINE_PAGE_UNAVAILABLE".into());
                self.publish_routine(&service, &run).await;
                return;
            };
            prompt.push_str(&format!(
                "\nPublish the output using update_page with pageId {page} and expectedRevision {revision}."
            ));
            Some((page.to_owned(), revision))
        } else {
            None
        };
        let model = tokio::time::timeout(
            MODEL_PREPARATION_TIMEOUT,
            self.load_model_for_role(&owner, "project_agent", &cancel),
        )
        .await;
        let Ok(Ok((model, _))) = model else {
            run.status = if cancel.is_cancelled() {
                RoutineRunStatus::Cancelled
            } else {
                RoutineRunStatus::Failed
            };
            run.reason = Some(
                match model {
                    Ok(Err(error)) => error.code(),
                    _ => "MODEL_PREPARATION_TIMEOUT",
                }
                .into(),
            );
            self.publish_routine(&service, &run).await;
            return;
        };
        let conversation = uuid::Uuid::new_v4().to_string();
        run.conversation_id = Some(conversation.clone());
        run.status = RoutineRunStatus::Running;
        if !self.publish_routine(&service, &run).await {
            return;
        }
        let id = run.id.clone();
        let configured = self
            .routine_timeout
            .get()
            .copied()
            .unwrap_or(UNATTENDED_TIMEOUT);
        let timeout = legacy.as_ref().map_or(configured, |limits| {
            configured.min(Duration::from_millis(limits.timeout_ms))
        });
        let deadline = BackgroundDeadline::new(&cancel, timeout);
        let (outcome, mut run, page) = deadline
            .run(CURRENT_ROUTINE.scope(
                RoutineExecution {
                    run: RefCell::new(run),
                    page: RefCell::new(None),
                },
                async {
                    let result = self
                        .host
                        .run_isolated_bot_turn(
                            IsolatedBotTurn {
                                workspace_id: &owner,
                                conversation_id: &conversation,
                                input_id: &id,
                                text: &prompt,
                                attachments: Vec::new(),
                                context: IsolatedBotContext {
                                    bus_delivery_ids: Vec::new(),
                                    bus_origin: None,
                                    public_history: None,
                                    background: true,
                                    allow_quiet: true,
                                    page_output: expected_page.clone(),
                                    group_origin: None,
                                    capability_ceiling: legacy
                                        .map(|limits| limits.capability_ceiling),
                                },
                            },
                            &model,
                            deadline.token(),
                        )
                        .await;
                    CURRENT_ROUTINE.with(|active| {
                        (
                            result,
                            active.run.borrow().clone(),
                            active.page.borrow().clone(),
                        )
                    })
                },
            ))
            .await;
        match outcome.map(|outcome| outcome.end) {
            Ok(TurnEndKind::ReplyCommitted { message_id }) if message_id == "silent" => {
                run.status = RoutineRunStatus::Succeeded;
                if definition.output_mode != RoutineOutputMode::SilentOnNoReply {
                    run.summary = Some("NO_REPLY".into());
                }
            }
            Ok(TurnEndKind::ReplyCommitted { message_id }) => {
                let public = self
                    .host
                    .conversations()
                    .read_committed_message(&conversation, &message_id)
                    .ok()
                    .and_then(|snapshot| snapshot.history.messages.into_iter().next());
                run.summary = public
                    .as_ref()
                    .and_then(|row| row["content"].as_str())
                    .map(|text| text.chars().take(2000).collect());
                run.status = RoutineRunStatus::Succeeded;
                run.message_id = Some(message_id);
                if definition.output_mode != RoutineOutputMode::UpdatePage {
                    let delivery = public
                        .as_ref()
                        .and_then(|row| row["content"].as_str())
                        .ok_or(peer_project_agent::ProjectError::code(
                            "ROUTINE_REPLY_UNAVAILABLE",
                        ))
                        .and_then(|text| self.deliver_routine_reply(&owner, &run, text));
                    match delivery {
                        Ok(()) => {}
                        Err(error) => {
                            run.status = RoutineRunStatus::Blocked;
                            run.reason = Some(error.code.into());
                        }
                    }
                }
            }
            Ok(TurnEndKind::UserStopped | TurnEndKind::Preempted) => {
                run.status = RoutineRunStatus::Cancelled
            }
            Ok(TurnEndKind::Failed { code }) => {
                run.status = RoutineRunStatus::Failed;
                run.reason = Some(code);
            }
            Err(error) => {
                run.status = if error.code == "BOT_TURN_IN_FLIGHT" {
                    RoutineRunStatus::Skipped
                } else {
                    RoutineRunStatus::Failed
                };
                run.reason = Some(error.code.into());
            }
            _ => {
                run.status = RoutineRunStatus::Blocked;
                run.reason = Some("ROUTINE_TURN_UNSETTLED".into());
            }
        }
        if run.reason.as_deref() == Some("ROUTINE_PERMISSION_DENIED") {
            run.status = RoutineRunStatus::Blocked;
        }
        if deadline.timed_out() && run.status != RoutineRunStatus::Succeeded {
            run.status = RoutineRunStatus::TimedOut;
            run.reason = Some("ROUTINE_TIMEOUT".into());
        }
        apply_page_result(&self.data_home, &mut run, expected_page, page);
        self.publish_routine(&service, &run).await;
    }

    async fn execute_group_routine(
        self: &Arc<Self>,
        job: ClaimedRoutine,
        cancel: CancellationToken,
    ) {
        let service = RoutineService::new(&self.data_home);
        let definition = job.routine.definition;
        let mut run = job.run;
        let group = peer_project_agent::group_chat::GroupChatOrchestrator::new(&self.data_home)
            .get(&definition.target_id);
        let Ok(group) = group else {
            run.status = RoutineRunStatus::Blocked;
            run.reason = Some("ROUTINE_TARGET_UNAVAILABLE".into());
            self.publish_routine(&service, &run).await;
            return;
        };
        let mut prompt = definition.prompt;
        let expected = if definition.output_mode == RoutineOutputMode::UpdatePage {
            let id = definition.target_page_id.as_deref().unwrap_or("");
            let revision = PageService::new(&self.data_home, Some(&group.meta.coordinator_bot_id))
                .request("get", json!({"pageId":id}))
                .ok()
                .and_then(|(result, _)| result["record"]["revision"].as_u64());
            let Some(revision) = revision else {
                run.status = RoutineRunStatus::Blocked;
                run.reason = Some("ROUTINE_PAGE_UNAVAILABLE".into());
                self.publish_routine(&service, &run).await;
                return;
            };
            prompt.push_str(&format!("\nThe coordinator should publish the output using update_page with pageId {id} and expectedRevision {revision}."));
            Some((id.to_owned(), revision))
        } else {
            None
        };
        run.status = RoutineRunStatus::Running;
        if !self.publish_routine(&service, &run).await {
            return;
        }
        let id = run.id.clone();
        let deadline = BackgroundDeadline::new(
            &cancel,
            self.routine_timeout
                .get()
                .copied()
                .unwrap_or(UNATTENDED_TIMEOUT),
        );
        let (outcome, mut run, page) = deadline
            .run(CURRENT_ROUTINE.scope(
                RoutineExecution {
                    run: RefCell::new(run),
                    page: RefCell::new(None),
                },
                async {
                    let result = self
                        .run_group_routine(
                            &definition.target_id,
                            &id,
                            &prompt,
                            &expected,
                            deadline.token(),
                        )
                        .await;
                    CURRENT_ROUTINE.with(|active| {
                        (
                            result,
                            active.run.borrow().clone(),
                            active.page.borrow().clone(),
                        )
                    })
                },
            ))
            .await;
        match outcome {
            Ok(reply) => {
                run.status = if cancel.is_cancelled() {
                    RoutineRunStatus::Cancelled
                } else {
                    RoutineRunStatus::Succeeded
                };
                run.message_id = reply.message_id;
                run.summary = reply.text.map(|text| text.chars().take(2000).collect());
            }
            Err("GROUP_TURN_IN_FLIGHT") => {
                run.status = RoutineRunStatus::Skipped;
                run.reason = Some("ROUTINE_TARGET_BUSY".into());
            }
            Err(code) => {
                run.status = RoutineRunStatus::Failed;
                run.reason = Some(code.into());
            }
        }
        if run.reason.as_deref() == Some("ROUTINE_PERMISSION_DENIED") {
            run.status = RoutineRunStatus::Blocked;
        }
        if deadline.timed_out() && run.status != RoutineRunStatus::Succeeded {
            run.status = RoutineRunStatus::TimedOut;
            run.reason = Some("ROUTINE_TIMEOUT".into());
        }
        apply_page_result(&self.data_home, &mut run, expected, page);
        self.publish_routine(&service, &run).await;
    }

    fn deliver_routine_reply(
        &self,
        owner: &str,
        run: &RoutineRun,
        text: &str,
    ) -> Result<(), peer_project_agent::ProjectError> {
        let profile = self
            .host
            .profiles()
            .read_strict(owner)?
            .filter(|profile| profile.is_active())
            .ok_or_else(|| peer_project_agent::ProjectError::code("ROUTINE_TARGET_UNAVAILABLE"))?;
        let conversation = self.host.logical_main(&profile)?;
        self.host.lifecycle_anchor(
            &profile,
            peer_store::matter::v10::LifecycleAnchor::Routine {
                routine: &run.routine_id,
                run: &run.id,
                conversation: run.conversation_id.as_deref().ok_or_else(|| {
                    peer_project_agent::ProjectError::code("ROUTINE_REPLY_UNAVAILABLE")
                })?,
            },
            text,
        )?;
        self.emit_conversation_changed(owner, Some(&conversation));
        Ok(())
    }

    async fn publish_routine(&self, service: &RoutineService, run: &RoutineRun) -> bool {
        let Ok(routine) = service.transition(run, self.routine_now()) else {
            return false;
        };
        let _ = self
            .peer
            .emit::<peer_contract::registry::RoutineChanged>(peer_contract::events::RoutineNotice {
                r#type: None,
                routine_id: Some(routine.id),
                revision: Some(routine.revision),
                globally_paused: None,
                run_id: None,
                status: None,
            })
            .await;
        true
    }
}

fn apply_page_result(
    home: &Path,
    run: &mut RoutineRun,
    expected: Option<(String, u64)>,
    page: Option<PageUpdated>,
) {
    if let Some((id, revision)) = expected {
        if run.status == RoutineRunStatus::Failed
            && matches!(
                run.reason.as_deref(),
                Some("permission_policy_changed" | "REVISION_CONFLICT" | "GROUP_SPEAKER_FAILED")
            )
            && peer_store::pages::DocumentPages::new(home)
                .record(&id)
                .is_ok_and(|page| page.revision != revision)
        {
            run.status = RoutineRunStatus::Blocked;
            run.reason = Some("ROUTINE_PAGE_UPDATE_RETRY_REQUIRED".into());
            return;
        }
        if run.status != RoutineRunStatus::Succeeded {
            return;
        }
        if let Some(page) = page.filter(|page| page.page_id == id && page.revision == revision + 1)
        {
            run.page_id = Some(page.page_id);
            run.page_revision = Some(page.revision);
        } else {
            run.status = RoutineRunStatus::Blocked;
            run.reason = Some("ROUTINE_PAGE_UPDATE_RETRY_REQUIRED".into());
        }
    }
}
