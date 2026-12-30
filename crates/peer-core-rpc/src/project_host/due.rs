//! One reactor per enabled project host. Discovery and commit both check
//! the writer lease. A takeover cannot inherit a previously selected job.
use super::*;
use peer_project_agent::vnext::{
    self, VNextError,
    context::digest,
    scheduler::{Bot, BreakerBinding, Commit, Dispatcher, Job, SystemClock, UnifiedScheduler},
};
use peer_protocol::{projection::CauseCode, runtime_harness::RuntimeKind};
use peer_store::matter::v10::{self as db, DueKind::*};

/// Deterministic configuration/binding/authorization failure causes (matching
/// `peer_project_agent::vnext::host::finish_turn`) that cannot succeed until
/// runtime binding, model policy, or writer generation changes.
///
/// Transient causes (such as `ModelLoadFailed`) remain governed by the mailbox's
/// bounded retry schedule and explicit `reopen_finalization` flow so transient
/// outages never freeze retries for 60s or permanently block reopened delivery
/// while no background `DueKind::Probe` runner is mounted.
const LIVE_BREAKER_CAUSES: &[CauseCode] = &[
    CauseCode::ProfileMissing,
    CauseCode::BindingInvalid,
    CauseCode::AdmissionDenied,
    CauseCode::ConfigReadFailed,
    CauseCode::ModelMismatch,
    CauseCode::HelperNotFound,
    CauseCode::HelperDenied,
];

pub(super) struct LiveDispatcher {
    rt: Arc<ProjectHostRuntime>,
    bindings: Vec<BreakerBinding>,
    external_bots: std::collections::HashSet<Bot>,
}

impl LiveDispatcher {
    pub(super) fn new(rt: Arc<ProjectHostRuntime>) -> Self {
        Self {
            rt,
            bindings: Vec::new(),
            external_bots: std::collections::HashSet::new(),
        }
    }
}

impl Dispatcher for LiveDispatcher {
    fn schedule_filter(&self) -> db::DueScheduleFilter {
        db::DueScheduleFilter {
            writer_owner: Some(self.rt.host.host_id().to_owned()),
            task_turns_only: true,
            sources: Some(vec![
                Input,
                Mail,
                Gate,
                GateExpiry,
                ReviewExpiry,
                WorkerAnswer,
                Timeline,
                TimelineExpiry,
                MailExpiry,
                InputExpiry,
                RunExpiry,
            ]),
            ..Default::default()
        }
    }

    fn refresh(&mut self, k: &db::MatterKernelV10) {
        let mut next = Vec::new();
        let mut external = std::collections::HashSet::new();
        let Ok(entries) = self.rt.host.registry().list() else {
            self.bindings.clear();
            self.external_bots.clear();
            return;
        };
        for entry in entries {
            let workspace = &entry.workspace_id;
            let Some(profile) = self.rt.host.profiles().read(workspace) else {
                continue;
            };
            if !profile.is_active() {
                continue;
            }
            let Some(bot_id) = profile.registration_id.as_deref() else {
                continue;
            };
            let Ok(Some(writer)) = k.workspace_writer_state(workspace) else {
                continue;
            };
            let Ok(Some(logical)) = k.logical_for_bot(workspace, bot_id) else {
                continue;
            };
            let Ok(head) = k.foreground_head(workspace, bot_id, &logical) else {
                continue;
            };
            let binding = head
                .runtime
                .map(|r| r.binding)
                .or(profile.runtime_binding)
                .unwrap_or_default();
            if binding.kind != RuntimeKind::Peer {
                external.insert((workspace.clone(), bot_id.to_owned()));
            }
            let provider_ref =
                digest(json!([binding, profile.model_policy, bot_id, head.generation]).to_string());
            next.push(BreakerBinding {
                bot: (workspace.clone(), bot_id.to_owned()),
                provider_ref,
                generation: writer.generation,
                causes: LIVE_BREAKER_CAUSES.to_vec(),
            });
        }
        self.bindings = next;
        self.external_bots = external;
    }

    fn bindings(&self) -> &[BreakerBinding] {
        &self.bindings
    }

    fn single_concurrency(&self, bot: &Bot) -> bool {
        if self.rt.settings.lock().ok().and_then(|s| s.concurrency) == Some(1) {
            return true;
        }
        if self.external_bots.contains(bot) {
            return true;
        }
        self.rt
            .host
            .profiles()
            .read(&bot.0)
            .filter(|p| p.is_active() && p.registration_id.as_deref() == Some(bot.1.as_str()))
            .and_then(|p| p.runtime_binding)
            .is_some_and(|b| b.kind != RuntimeKind::Peer)
    }

    fn defer_mail_for_user_queue(&self, k: &db::MatterKernelV10, workspace: &str) -> bool {
        k.has_auto_queued_main_chat_deliveries(workspace)
            .unwrap_or(false)
    }

    fn claim(
        &mut self,
        k: &mut db::MatterKernelV10,
        item: db::DueItem,
        now: i64,
        cancel: CancellationToken,
    ) -> vnext::Result<Job> {
        let rt = self.rt.clone();
        let workspace = item.workspace_id.clone();
        let writer = k
            .workspace_writer_state(&workspace)?
            .ok_or(VNextError::StaleEpoch)?;
        let epoch = rt
            .host
            .lease_epoch(&workspace)
            .ok_or(VNextError::StaleEpoch)?;
        if item.kind == Input {
            return super::logical_input::claim(rt, k, item, now, cancel, writer, epoch);
        }
        if matches!(item.kind, Mail | Gate) {
            return super::task_turn::claim(rt, k, item, now, cancel, writer, epoch);
        }
        let commit: Commit = Box::new(move |k, now| {
            if cancel.is_cancelled()
                || !rt.is_enabled()
                || !rt.host.holds_lease_generation(&workspace, &epoch)
            {
                return Err(VNextError::StaleEpoch);
            }
            let f = db::Fence {
                workspace: &workspace,
                owner: rt.host.host_id(),
                generation: writer.generation,
                now,
            };
            match item.kind {
                Timeline | TimelineExpiry => {
                    if !rt.host.profiles().read(&workspace).is_some_and(|p| {
                        p.is_active() && p.registration_id.as_deref() == Some(&item.bot_id)
                    }) || k.logical_for_bot(&workspace, &item.bot_id)?.as_deref()
                        != Some(&item.key)
                    {
                        return Err(VNextError::PermissionDenied);
                    }
                    match k.commit_next_timeline_item(f, &item.key) {
                        Ok(Some(message)) => {
                            rt.clear_delivery_blocker(&workspace, &[InputDeliveryStage::Commit]);
                            rt.emit_conversation_changed(&workspace, Some(&item.key));
                            if k.restore_after_wake_answer(f, &item.bot_id, &item.key, &message)? {
                                rt.emit_changed(vec![workspace.clone()]);
                                rt.notify_due_work_and_wake(&workspace);
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            if k.blocked_input_delivery(&workspace, &item.bot_id, &item.key)?
                                .is_some()
                            {
                                let code = if matches!(
                                    e,
                                    db::Error::DigestConflict | db::Error::Corrupt
                                ) {
                                    "BACKGROUND_HISTORY_CORRUPT"
                                } else {
                                    "INPUT_COMMIT_FAILED"
                                };
                                rt.set_delivery_blocker(
                                    &workspace,
                                    InputDeliveryBlocker::new(
                                        InputDeliveryStage::Commit,
                                        code,
                                        Some(1),
                                    ),
                                );
                            }
                            return Err(e.into());
                        }
                    }
                }
                ReviewExpiry => {
                    k.expire_review(f, &item.key)?;
                    rt.emit_changed(vec![workspace]);
                }
                GateExpiry => {
                    k.expire_gate(
                        db::Operation {
                            fence: f,
                            key: &uuid::Uuid::new_v4().to_string(),
                        },
                        &item.key,
                    )?;
                    rt.emit_changed(vec![workspace]);
                }
                WorkerAnswer => {
                    if !rt.host.profiles().read(&workspace).is_some_and(|p| {
                        p.is_active() && p.registration_id.as_ref() == Some(&item.bot_id)
                    }) {
                        return Err(VNextError::PermissionDenied);
                    }
                    let key = format!("worker-answer:{}", item.key);
                    k.consume_worker_answer(
                        db::Operation {
                            fence: f,
                            key: &key,
                        },
                        &item.bot_id,
                        &item.key,
                    )?;
                    rt.wake_workspace(&workspace);
                    rt.emit_changed(vec![workspace]);
                }
                MailExpiry | InputExpiry | RunExpiry => {
                    let key = format!("reclaim:{}", uuid::Uuid::new_v4());
                    let expired = k.reclaim_expired_leases_batch(
                        db::Operation {
                            fence: f,
                            key: &key,
                        },
                        32,
                    )?;
                    if expired.inputs > 0
                        && let Some(logical) = k.logical_for_bot(&workspace, &item.bot_id)?
                    {
                        crate::worker_delivery_rpc::emit_queue_delta(
                            &rt,
                            &workspace,
                            peer_contract::worker_delivery::WorkerDeliveryTargetKind::MainChat,
                            &logical,
                        );
                        rt.emit_conversation_changed(&workspace, Some(&logical));
                    }
                    rt.emit_changed(vec![workspace]);
                }
                _ => return Err(VNextError::Incompatible),
            }
            Ok(())
        });
        Ok(Box::pin(async move { commit }))
    }
}

impl ProjectHostRuntime {
    pub(super) fn start_due_work(self: &Arc<Self>, cancel: CancellationToken) {
        let mut dispatcher = LiveDispatcher::new(self.clone());
        let mut scheduler = UnifiedScheduler {
            notify: self.due_work.clone(),
            ..Default::default()
        };
        self.spawner.spawn_send(async move {
            loop {
                if cancel.is_cancelled() {
                    break;
                }
                let outcome = match db::MatterKernelV10::open_live(&dispatcher.rt.data_home) {
                    Ok(mut k) => {
                        scheduler
                            .run(&mut k, &SystemClock, &mut dispatcher, cancel.clone())
                            .await
                    }
                    Err(e) => Err(e.into()),
                };
                if outcome.is_ok() {
                    break;
                }
                // A damaged or revoked head must never spin, and cancellation
                // must still interrupt a delayed retry.
                tokio::select! {
                    _=cancel.cancelled()=>break,
                    _=tokio::time::sleep(Duration::from_secs(1))=>{}
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CoreEngine, CoreServerConfig};
    use peer_project_agent::vnext::scheduler::open_breakers;
    use peer_protocol::runtime_harness::RuntimeBinding;

    #[tokio::test]
    async fn adr164_live_dispatcher_wires_bindings_breakers_and_single_concurrency() {
        let home = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let engine = CoreEngine::new(
            CoreServerConfig::new("0.1.0-test", home.path().to_owned()),
            CancellationToken::new(),
            None,
        )
        .unwrap();
        let rt = engine.project_host.clone();
        let (entry, profile) = rt
            .host
            .bind_workspace(workspace_dir.path(), Some("Live Breaker Bot"))
            .unwrap();
        let ws = entry.workspace_id.clone();
        let bot_id = profile.registration_id.clone().unwrap();
        let bot: Bot = (ws.clone(), bot_id.clone());
        rt.host.ensure_lease(&ws).unwrap();

        let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let writer = k
            .workspace_writer_state(&ws)
            .unwrap()
            .expect("ensure_lease must initialize workspace writer state");
        let mut dispatcher = LiveDispatcher::new(rt.clone());
        dispatcher.refresh(&k);

        let binding = dispatcher
            .bindings()
            .iter()
            .find(|b| b.bot == bot)
            .expect("LiveDispatcher::bindings() must expose active workspace binding");
        assert_eq!(binding.generation, writer.generation);
        assert!(
            open_breakers(&k, dispatcher.bindings(), now)
                .unwrap()
                .is_empty()
        );

        // Deterministic breaker failure trips open_breakers through LiveDispatcher::bindings().
        k.record_model_breaker_failure(
            db::Operation {
                fence: db::Fence {
                    workspace: &ws,
                    owner: rt.host.host_id(),
                    generation: writer.generation,
                    now,
                },
                key: "live-breaker-trip",
            },
            &binding.provider_ref,
            "MODEL_MISMATCH",
            writer.generation,
            true,
        )
        .unwrap();
        let opened = open_breakers(&k, dispatcher.bindings(), now + 100).unwrap();
        assert!(
            opened.contains(&bot),
            "LiveDispatcher::bindings() must surface tripped model breakers to UnifiedScheduler"
        );

        // single_concurrency is false by default for Peer Core with default settings,
        // true when concurrency == Some(1), and true for external CLI runtimes.
        assert!(!dispatcher.single_concurrency(&bot));
        rt.settings.lock().unwrap().concurrency = Some(1);
        assert!(dispatcher.single_concurrency(&bot));
        rt.settings.lock().unwrap().concurrency = None;
        assert!(!dispatcher.single_concurrency(&bot));

        rt.host
            .profiles()
            .set_runtime_binding(
                &ws,
                Some(RuntimeBinding {
                    kind: RuntimeKind::Codex,
                    ..Default::default()
                }),
            )
            .unwrap();
        dispatcher.refresh(&k);
        assert!(dispatcher.single_concurrency(&bot));
    }
}
