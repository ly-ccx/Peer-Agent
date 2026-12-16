//! One reactor per enabled project host. Discovery and commit both check
//! the writer lease. A takeover cannot inherit a previously selected job.
use super::*;
use peer_project_agent::vnext::{
    self, VNextError,
    scheduler::{Commit, Dispatcher, Job, SystemClock, UnifiedScheduler},
};
use peer_store::matter::v10::{self as db, DueKind::*};

struct LiveDispatcher(Arc<ProjectHostRuntime>);
impl Dispatcher for LiveDispatcher {
    fn schedule_filter(&self) -> db::DueScheduleFilter {
        db::DueScheduleFilter {
            writer_owner: Some(self.0.host.host_id().to_owned()),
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
    fn claim(
        &mut self,
        k: &mut db::MatterKernelV10,
        item: db::DueItem,
        now: i64,
        cancel: CancellationToken,
    ) -> vnext::Result<Job> {
        let rt = self.0.clone();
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
                        Ok(Some(_)) => {
                            rt.clear_delivery_blocker(&workspace, &[InputDeliveryStage::Commit]);
                            rt.emit_conversation_changed(&workspace, Some(&item.key));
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
                    k.reclaim_expired_leases_batch(
                        db::Operation {
                            fence: f,
                            key: &key,
                        },
                        32,
                    )?;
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
        let mut dispatcher = LiveDispatcher(self.clone());
        let mut scheduler = UnifiedScheduler {
            notify: self.due_work.clone(),
            ..Default::default()
        };
        self.spawner.spawn_send(async move {
            loop {
                if cancel.is_cancelled() {
                    break;
                }
                let outcome = match db::MatterKernelV10::open_live(&dispatcher.0.data_home) {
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
