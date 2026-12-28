//! The transition lock serializes admission with the durable stop intent.
//! Never hold SQLite or the transition lock while waiting for process exit.
use super::*;
use crate::worktree::workbench::{binding_key, store_error};
use peer_runtime::{
    harness::WorkerProcesses,
    manifest::{RuntimeInstanceStore, WorkerStart},
};
use peer_store::matter::{
    MatterStore,
    worktree_fences::{Binding, Stop, WorkerKey},
};

#[derive(Clone)]
pub(super) struct Episode {
    pub(super) cancel: CancellationToken,
    pub(super) closed: Arc<std::sync::atomic::AtomicBool>,
    pub(super) processes: WorkerProcesses,
    pub(super) key: WorkerKey,
    // Only the running launch owns the start. The episode registry must not
    // keep an old launch alive or recreate it from a persisted launchRef.
    start: Arc<OnceLock<std::sync::Weak<WorkerStart>>>,
    effects_settled: Arc<std::sync::atomic::AtomicBool>,
    done: Arc<(Mutex<bool>, std::sync::Condvar)>,
}
pub(super) struct Registration(pub Episode, PathBuf, String);
impl Drop for Registration {
    fn drop(&mut self) {
        let (done, wake) = &*self.0.done;
        if let Ok(mut done) = done.lock() {
            *done = true;
            wake.notify_all();
        }
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire)
            && let Some(proof) = self.0.proof(&self.0.key, false)
        {
            // A failed write leaves the fence in place. An owner may retry
            // reconciliation while the live host still holds its receipt.
            let _ =
                MatterStore::new(&self.1).write(&self.2, |tx| tx.record_reap(&self.0.key, &proof));
        }
    }
}
// This snapshot is deliberately not a permit. Neither the registry nor
// the conversation store is locked across an Actor wait.
pub(super) struct PeerObservation {
    pub(super) execution: peer_protocol::ConversationExecutionIdentity,
    pub(super) admission: Value,
}

impl Episode {
    /// Call under the transition lock (stop admission). Exclude episode exit
    /// and catalog changes, without waiting for a worker or a catalog writer.
    pub(super) fn try_hold_start(&self, home: &Path, workspace: &str) -> Option<impl Sized + '_> {
        self.try_hold_policy(home, workspace, false)
    }

    pub(super) fn launch(&self) -> Option<Arc<WorkerStart>> {
        self.start.get()?.upgrade()
    }

    pub(super) fn try_hold_policy(
        &self,
        home: &Path,
        workspace: &str,
        require_exempt: bool,
    ) -> Option<impl Sized + '_> {
        let done = self.done.0.try_lock().ok()?;
        if *done
            || self.closed.load(std::sync::atomic::Ordering::Acquire)
            || self.cancel.is_cancelled()
        {
            return None;
        }
        let start = self.start.get()?.upgrade()?;
        let (bot, policy, profile) =
            crate::BotProfileStore::new(home).try_hold_worker_registration(workspace)?;
        if require_exempt && super::session_status::plan_approval_required(&policy, true) {
            return None;
        }
        let catalog = RuntimeInstanceStore::new(home)
            .try_hold_worker_start(&start, &self.key, workspace, &bot)
            .ok()?;
        Some((catalog, profile, done))
    }

    pub(super) fn peer_receiver(
        &self,
        supervisor: &SessionSupervisor,
        workspace: &str,
    ) -> Option<PeerObservation> {
        let start = self.start.get()?.upgrade()?;
        let (execution, frozen) = start.observe_peer_receiver(&supervisor.conversations)?;
        let _transition = supervisor.transitions.try_lock().ok()?;
        let _launch = self.try_hold_start(&supervisor.data_home, workspace)?;
        Some(PeerObservation {
            execution: execution.clone(),
            admission: super::runtime_identity::admission(
                &self.key.generation,
                self.key.follow_up_epoch,
                frozen,
                Some(&start),
            ),
        })
    }

    fn proof(&self, k: &WorkerKey, wait: bool) -> Option<String> {
        if &self.key != k {
            return None;
        }
        let (done, wake) = &*self.done;
        let mut done = done.lock().ok()?;
        if !*done && wait {
            done = wake
                .wait_timeout_while(done, std::time::Duration::from_millis(1200), |done| !*done)
                .ok()?
                .0;
        }
        if !*done {
            return None;
        }
        if !self
            .effects_settled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let processes = self.processes.receipt()?;
        Some(format!(
            "worker-stop:{}",
            sha256_json(&json!([std::process::id(), k, processes]))
        ))
    }
}
fn required(v: &Value) -> Result<&str, ProjectError> {
    v.as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProjectError::code("OUTCOME_UNKNOWN"))
}
fn worker_key(plan: &Value, tree: Option<String>) -> Result<WorkerKey, ProjectError> {
    let origin = &plan["delegationOrigin"];
    let session = required(&origin["sessionId"])?;
    let epoch = origin["followUpEpoch"].as_u64().unwrap_or(0);
    let generation = required(&origin["executionGeneration"])?;
    let admission = &origin["runtimeAdmission"];
    let attempt = if admission["generation"] == generation && admission["epoch"] == epoch {
        required(&admission["identity"]["attemptId"])?.to_owned()
    } else if origin["continueWorkerConversation"] == true
        && origin["workerRuntimeSelection"]["origin"].is_object()
    {
        required(&origin["activeAttemptId"])?.to_owned()
    } else if let Some(initial) = origin["initialAttemptId"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        initial.to_owned()
    } else if session_execution_ended(plan) {
        // Older completed Plans predate attempt IDs. Only project a historical identity.
        format!("legacy:{generation}:{epoch}")
    } else {
        return Err(ProjectError::code("OUTCOME_UNKNOWN"));
    };
    Ok(WorkerKey {
        session_id: session.into(),
        run_id: if let Some(run) = plan["checkpointRun"].as_str() {
            run.into()
        } else if epoch == 0 {
            session.into()
        } else {
            format!("{session}-{epoch}-{attempt}")
        },
        attempt_id: attempt,
        follow_up_epoch: epoch,
        generation: generation.into(),
        worktree_id: tree,
    })
}

impl SessionSupervisor {
    pub(super) fn bind_episode_start(
        &self,
        key: &WorkerKey,
        start: WorkerStart,
    ) -> Result<Arc<WorkerStart>, ProjectError> {
        let lost = || ProjectError::code("worker_delivery_unconfirmed");
        let live = self.worker_episodes.lock().map_err(|_| lost())?;
        let episode = live
            .get(&key.generation)
            .filter(|e| e.key == *key)
            .ok_or_else(lost)?;
        let start = Arc::new(start);
        episode
            .start
            .set(Arc::downgrade(&start))
            .map_err(|_| lost())?;
        Ok(start)
    }

    pub(super) fn followup_episode(&self, session: &str, epoch: u64) -> Option<Episode> {
        let live = self.worker_episodes.try_lock().ok()?;
        let mut matching = live.values().filter(|e| {
            e.key.session_id == session
                && e.key.follow_up_epoch == epoch
                && e.start.get().is_some_and(|start| start.strong_count() != 0)
        });
        let original = matching.next()?;
        matching.next().is_none().then(|| original.clone())
    }

    pub(super) fn register_episode(
        &self,
        plan: &Value,
        cancel: &CancellationToken,
    ) -> Result<Registration, ProjectError> {
        let key = worker_key(plan, self.index_binding(plan)?.map(|b| b.id))?;
        let mut live = self
            .worker_episodes
            .lock()
            .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?;
        if live
            .get(&key.generation)
            .is_some_and(|prior| prior.done.0.lock().map_or(true, |done| !*done))
        {
            return Err(ProjectError::code("session_state_changed"));
        }
        live.retain(|_, episode| {
            episode.closed.load(std::sync::atomic::Ordering::Acquire)
                || episode.done.0.lock().map_or(true, |done| !*done)
        });
        let episode = Episode {
            cancel: cancel.child_token(),
            closed: Arc::default(),
            processes: WorkerProcesses::default(),
            key: key.clone(),
            start: Arc::default(),
            effects_settled: Arc::default(),
            done: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
        };
        live.insert(key.generation, episode.clone());
        Ok(Registration(
            episode,
            self.data_home.clone(),
            required(&plan["delegationOrigin"]["workspaceId"])?.to_owned(),
        ))
    }
    pub(crate) fn authorize_plan(&self, plan: &Value) -> Result<(), ProjectError> {
        let origin = &plan["delegationOrigin"];
        if origin["workerAdmissionClosed"].is_string()
            && origin["workerAdmissionClosed"] == origin["executionGeneration"]
            && origin["cancellation"]["phase"] != "completed"
        {
            return Err(ProjectError::code("WORKTREE_FENCED"));
        }
        let ws = origin["workspaceId"].as_str().unwrap_or_default();
        let id = origin["matterId"].as_str().unwrap_or_default();
        MatterStore::new(&self.data_home)
            .query(ws, crate::orchestration::workbench::plan_check(id, plan))
            .map(|_| ())
            .map_err(store_error)
    }
    pub(crate) fn index_binding(&self, plan: &Value) -> Result<Option<Binding>, ProjectError> {
        let Some(key) = binding_key(plan) else {
            return Ok(None);
        };
        let ws = required(&plan["delegationOrigin"]["workspaceId"])?;
        let id = required(&plan["planId"])?;
        let store = MatterStore::new(&self.data_home);
        if plan["worktreeCleanup"]["status"] == "cleaned" {
            return store
                .query(ws, peer_store::matter::MatterQuery::historical_binding(id))
                .map(Option::flatten)
                .map_err(store_error);
        }
        if let Some(binding) = store
            .query(ws, peer_store::matter::MatterQuery::binding(&key))
            .map(Option::flatten)
            .map_err(store_error)?
        {
            return Ok(Some(binding));
        }
        store
            .write(ws, |tx| {
                tx.index_worktree(&key, id, &uuid::Uuid::new_v4().to_string())
                    .map(Some)
            })
            .map_err(store_error)
    }
    pub(super) fn worker_effects_settled(&self, plan: &Value) {
        if let Ok(key) = worker_key(plan, None)
            && let Ok(live) = self.worker_episodes.lock()
            && let Some(e) = live.get(&key.generation)
            && key.session_id == e.key.session_id
            && key.follow_up_epoch == e.key.follow_up_epoch
            && key.attempt_id == e.key.attempt_id
        {
            e.effects_settled
                .store(true, std::sync::atomic::Ordering::Release)
        }
    }
    pub(super) fn has_live_episode(&self, plan: &Value) -> bool {
        let origin = &plan["delegationOrigin"];
        let generation = origin["executionGeneration"].as_str();
        let session_id = origin["sessionId"].as_str();
        let Ok(live) = self.worker_episodes.lock() else {
            return true;
        };
        live.iter().any(|(episode_generation, episode)| {
            let active = episode.done.0.lock().map_or(true, |done| !*done);
            active
                && (generation == Some(episode_generation.as_str())
                    || session_id == Some(episode.key.session_id.as_str()))
        })
    }

    pub(super) fn has_live_episode_key(&self, key: &WorkerKey) -> bool {
        let Ok(live) = self.worker_episodes.lock() else {
            return true;
        };
        live.iter().any(|(episode_generation, episode)| {
            let active = episode.done.0.lock().map_or(true, |done| !*done);
            active
                && (episode_generation == &key.generation
                    || episode.key.session_id == key.session_id)
        })
    }

    pub(crate) fn process_group(&self, plan: &Value) -> Option<WorkerProcesses> {
        let k = worker_key(plan, None).ok()?;
        self.process_group_key(&k)
    }

    pub(super) fn process_group_key(&self, k: &WorkerKey) -> Option<WorkerProcesses> {
        let live = self.worker_episodes.lock().ok()?;
        live.get(&k.generation)
            .filter(|e| {
                e.key.attempt_id == k.attempt_id
                    && e.key.session_id == k.session_id
                    && e.key.follow_up_epoch == k.follow_up_epoch
            })
            .map(|e| e.processes.clone())
    }
    pub(crate) fn worker_view(&self, plan: &Value) -> Result<Value, ProjectError> {
        let ws = required(&plan["delegationOrigin"]["workspaceId"])?;
        let k = worker_key(plan, self.index_binding(plan)?.map(|b| b.id))?;
        let mut view = json!(k);
        view["matterId"] = plan["delegationOrigin"]["matterId"].clone();
        view["executionState"] = json!(derive_session_status(plan));
        let fence = MatterStore::new(&self.data_home)
            .query(ws, peer_store::matter::MatterQuery::worker_fence(&k))
            .map(Option::flatten)
            .map_err(store_error)?;
        view["version"] = json!(fence.as_ref().map_or(1, |f| f.version));
        view["fenced"] = json!(fence.as_ref().is_some_and(|f| f.fenced));
        view["disposition"] = json!(fence.as_ref().map_or_else(
            || if session_execution_ended(plan) {
                "settled"
            } else {
                "active"
            },
            |f| f.disposition.as_str()
        ));
        if let Some(proof) = fence.and_then(|f| f.proof) {
            view["stopProofRef"] = json!(proof);
        }
        Ok(view)
    }
    pub(crate) fn stop_worker(
        &self,
        ws: &str,
        view: &Value,
        expected: u64,
        reason: &str,
        abandon: bool,
    ) -> Result<Value, ProjectError> {
        let unknown = || ProjectError::code("OUTCOME_UNKNOWN");
        let stale = || ProjectError::code("VERSION_CONFLICT");
        let k: WorkerKey = serde_json::from_value(view.clone()).map_err(|_| unknown())?;
        let (episode, version) = {
            let _lock = self.transition_lock()?;
            let mut plan = self
                .find_plan_by_session(ws, &k.session_id)
                .ok_or_else(stale)?;
            if worker_key(&plan, self.index_binding(&plan)?.map(|b| b.id))? != k {
                return Err(stale());
            }
            let current = self.worker_view(&plan)?;
            if current["version"] != expected {
                return Err(stale());
            }
            if current["fenced"] == true && current["disposition"] != "stopping" {
                return Err(ProjectError::code("WORKTREE_FENCED"));
            }
            if !matches!(current["disposition"].as_str(), Some("active" | "stopping")) {
                return Err(ProjectError::code("ALREADY_TERMINAL"));
            }
            if !plan["worktreeOperation"].is_null() {
                return Err(stale());
            }
            let episode = self
                .worker_episodes
                .lock()
                .map_err(|_| unknown())?
                .get(&k.generation)
                .cloned();
            // Close synchronous effect admission before the durable transition.
            if let Some(e) = &episode {
                e.closed.store(true, std::sync::atomic::Ordering::Release);
            }
            plan["delegationOrigin"]["workerAdmissionClosed"] = json!(k.generation);
            plan["delegationOrigin"]["cancellation"] =
                json!({"phase":"stopping","requestedAt":now_iso(),"reason":reason});
            // Bound abandonment uses the same two fences as an unconfirmed stop.
            let direct_abandon = abandon && !plan["checkpointRun"].is_string();
            let pending = if !direct_abandon && current["disposition"] == "stopping" {
                Ok(expected)
            } else {
                crate::matter::MatterService::new(&self.data_home)
                    .transition_worker(
                        ws,
                        &k,
                        expected,
                        if direct_abandon {
                            Stop::Abandon(reason)
                        } else {
                            Stop::Request(reason)
                        },
                    )
                    .map(|f| f.version)
            };
            // The worker token parents ExternalLaunchResources, its MCP
            // scope, host tool admission and the lease heartbeat.
            if let Some(e) = &episode {
                e.cancel.cancel();
            }
            self.cancel_live_verification(&k.session_id);
            if episode.is_none() && pending.is_err() {
                return Err(unknown());
            }
            if direct_abandon {
                external_worker::mark_unknown(&mut plan);
                plan["delegationOrigin"]["cancellation"]["phase"] = json!("awaiting_outcome");
            }
            self.write_plan(&plan).map_err(|_| unknown())?;
            let pending = pending.map_err(|_| unknown())?;
            if direct_abandon {
                return self.worker_view(&plan).map_err(|_| unknown());
            }
            (episode, pending)
        };
        let proof = episode
            .as_ref()
            .filter(|_| !abandon)
            .and_then(|e| e.proof(&k, true));
        let _lock = self.transition_lock()?;
        let mut plan = self
            .find_plan_by_session(ws, &k.session_id)
            .ok_or_else(unknown)?;
        if worker_key(&plan, self.index_binding(&plan)?.map(|b| b.id))? != k {
            return Err(unknown());
        }
        // The compatibility writer cannot attest an execution outcome. Keep
        // the stopping fence until the v10 owner records the unknown effect.
        let frozen = proof.is_none()
            && plan["delegationOrigin"]["matterId"].is_string()
            && plan["checkpointRun"].is_string();
        if frozen {
            external_worker::mark_unknown(&mut plan);
            self.persist_matter_terminal(&mut plan, None)?;
        }
        let event = proof.as_deref().map_or(Stop::Abandon(reason), Stop::Reaped);
        let result = crate::matter::MatterService::new(&self.data_home)
            .transition_worker(ws, &k, version, event)
            .map_err(|_| unknown())?;
        if result.fenced {
            external_worker::mark_unknown(&mut plan);
            plan["delegationOrigin"]["cancellation"]["phase"] = json!("awaiting_outcome");
        } else {
            mark_cancelled(&mut plan);
        }
        if !frozen {
            plan["updatedAt"] = json!(now_iso());
            self.write_plan(&plan).map_err(|_| unknown())?;
        }
        self.worker_view(&plan).map_err(|_| unknown())
    }
    pub(crate) fn recover_worker_fences(&self, ws: &str) {
        let sessions = MatterStore::new(&self.data_home)
            .query(
                ws,
                peer_store::matter::MatterQuery::proved_worker_sessions(),
            )
            .map(Option::unwrap_or_default);
        if let Ok(sessions) = sessions {
            for session in sessions {
                // Missing plans, stale identities and unsafe resources stay isolated.
                let _ = self.reconcile_worker_fence(ws, &session);
            }
        }
    }
    /// Used by lease recovery, the late-receipt pump and authorized closure requests.
    /// An interrupted host without a matching receipt retains protection.
    pub fn reconcile_worker_fence(
        &self,
        ws: &str,
        session: &str,
    ) -> Result<Option<Value>, ProjectError> {
        self.recheck_fence(ws, session, None)
    }
    pub(crate) fn recheck_fence(
        &self,
        ws: &str,
        session: &str,
        expected: Option<(&str, u64)>,
    ) -> Result<Option<Value>, ProjectError> {
        let _lock = self.transition_lock()?;
        let Some(mut plan) = self.find_plan_by_session(ws, session) else {
            return Ok(None);
        };
        let store = MatterStore::new(&self.data_home);
        if !store
            .query(
                ws,
                peer_store::matter::MatterQuery::has_unreconciled_fence(session),
            )
            .map(Option::unwrap_or_default)
            .map_err(store_error)?
        {
            // Recovery can win the race with an explicit review. Return the same
            // session-bound receipt instead of opening an unrelated legacy grant.
            if expected.is_none()
                && let Ok(view) = self.worker_view(&plan)
                && view["fenced"] == false
                && view["stopProofRef"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("worker-stop:"))
            {
                return Ok(Some(json!({"ok":true,"worker":view})));
            }
            return Ok(None);
        }
        let unresolved = || ProjectError::code("OUTCOME_UNKNOWN");
        let view = self.worker_view(&plan)?;
        let k: WorkerKey = serde_json::from_value(view.clone()).map_err(|_| unresolved())?;
        if expected.is_some_and(|(run, version)| view["runId"] != run || view["version"] != version)
        {
            return Err(ProjectError::code("VERSION_CONFLICT"));
        }
        if view["fenced"] != true || self.has_live_episode(&plan) {
            return Err(unresolved());
        }
        let proof = self
            .worker_episodes
            .lock()
            .map_err(|_| unresolved())?
            .get(&k.generation)
            .and_then(|e| e.proof(&k, false))
            .or_else(|| {
                view["stopProofRef"]
                    .as_str()
                    .filter(|s| s.starts_with("worker-stop:"))
                    .map(str::to_owned)
            })
            .ok_or_else(unresolved)?;
        let _common = self.fence_closure_lock(&plan)?;
        crate::matter::MatterService::new(&self.data_home)
            .transition_worker(
                ws,
                &k,
                view["version"].as_u64().ok_or_else(unresolved)?,
                if view["disposition"] == "stopping" {
                    Stop::Reaped(&proof)
                } else {
                    Stop::Reconciled(&proof)
                },
            )
            .map_err(|_| unresolved())?;
        mark_cancelled(&mut plan);
        self.write_plan(&plan).map_err(|_| unresolved())?;
        Ok(Some(json!({"ok":true,"worker":self.worker_view(&plan)?})))
    }
}
fn mark_cancelled(plan: &mut Value) {
    let raw_reason = plan["delegationOrigin"]["cancellation"]["reason"].as_str();
    let cause = external_worker::classify_worker_cancel_cause(raw_reason);
    let terminal = if cause == "user_cancelled" {
        "cancelled"
    } else {
        "interrupted"
    };
    let at = now_iso();
    plan["delegationOrigin"]["runtimeOutcome"] = json!(terminal);
    plan["status"] = json!(terminal);
    plan["delegationOrigin"]["phase"] = json!(terminal);
    plan["delegationOrigin"]["cancellation"]["phase"] = json!("completed");
    plan["delegationOrigin"]["cancellation"]["completedAt"] = json!(at);
    if terminal == "interrupted" {
        plan["failure"] = json!({
            "code": cause,
            "at": at,
            "diagnostic": {
                "failureStage": "execution",
                "failureReasonCode": cause,
                "deliveryReasonCode": cause,
            },
        });
    }
    plan["runner"]["status"] = json!(terminal);
    plan["runner"]["blockedReason"] = Value::Null;
}

#[cfg(test)]
#[test]
fn adr160_legacy_worker_is_visible_only_after_execution_ends() {
    use super::isolation_tests::{Fixture, init};
    let f = Fixture::new();
    init(f.workspace.path());
    let sup = f.host.supervisor();
    let (summary, mut plan) = f.spawn("worktree", None, None);
    let origin = plan["delegationOrigin"].as_object_mut().unwrap();
    origin.remove("initialAttemptId");
    origin.remove("runtimeAdmission");
    origin.insert("phase".into(), json!("running"));
    plan["status"] = json!("executing");
    plan["runner"]["status"] = json!("running");
    assert!(!session_execution_ended(&plan));
    assert_eq!(worker_key(&plan, None).unwrap_err().code, "OUTCOME_UNKNOWN");
    assert_eq!(sup.worker_view(&plan).unwrap_err().code, "OUTCOME_UNKNOWN");

    plan["delegationOrigin"]["phase"] = json!("completed");
    plan["status"] = json!("completed");
    plan["runner"]["status"] = json!("completed");
    assert!(session_execution_ended(&plan));
    sup.save_plan_json(&plan).unwrap();
    let view = sup.worker_view(&plan).unwrap();
    let generation = plan["delegationOrigin"]["executionGeneration"]
        .as_str()
        .unwrap();
    assert_eq!(view["sessionId"], summary.session_id);
    assert_eq!(view["attemptId"], format!("legacy:{generation}:0"));
    assert_eq!(view["disposition"], "settled");
    assert_eq!(view["fenced"], false);
    for method in [
        "project.worker.list",
        "project.worktree.list",
        "project.worktree.ps",
    ] {
        let rows = sup
            .owner_workbench(&sup.data_home, &f.scope, 1, method, &json!({}))
            .unwrap();
        let row = &rows["items"][0];
        let worker = if method == "project.worker.list" {
            row
        } else {
            &row["workers"][0]
        };
        assert_eq!(worker, &view, "{method}");
    }

    let origin = &mut plan["delegationOrigin"];
    origin["initialAttemptId"] = json!("initial");
    origin["runtimeAdmission"] =
        json!({"generation":"stale","epoch":0,"identity":{"attemptId":"old"}});
    assert_eq!(worker_key(&plan, None).unwrap().attempt_id, "initial");
    plan["delegationOrigin"]["runtimeAdmission"] =
        json!({"generation":view["generation"],"epoch":0,"identity":{}});
    assert_eq!(worker_key(&plan, None).unwrap_err().code, "OUTCOME_UNKNOWN");
}

#[cfg(all(
    test,
    feature = "test-fixtures",
    any(target_os = "macos", target_os = "linux")
))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adr160_episode_proof_binds_identity_and_drained_effects() {
    use super::isolation_tests::{Fixture, init};
    let f = Fixture::new();
    init(f.workspace.path());
    let supervisor = f.host.supervisor();
    let (_, plan) = f.spawn("worktree", None, None);
    let registration = supervisor
        .register_episode(&plan, &CancellationToken::new())
        .unwrap();
    let episode = registration.0.clone();
    let k = episode.key.clone();
    let (ready, started) = tokio::sync::oneshot::channel();
    let root = f.workspace.path().to_owned();
    let worker = tokio::spawn(async move {
        registration
            .0
            .processes
            .fixture_worker(&root, ready, registration.0.cancel.clone())
            .await
            .unwrap();
        drop(registration);
    });
    started.await.unwrap();
    assert!(episode.proof(&k, false).is_none());
    assert!(!episode.processes.members().unwrap().is_empty());
    let mut closed = plan.clone();
    closed["delegationOrigin"]["workerAdmissionClosed"] = json!(k.generation);
    assert_eq!(
        SessionSupervisor::check_episode_generation(&plan, &closed)
            .unwrap_err()
            .code,
        "WORKTREE_FENCED"
    );
    let scope = episode.cancel.child_token();
    episode
        .closed
        .store(true, std::sync::atomic::Ordering::Release);
    episode.cancel.cancel();
    assert!(scope.is_cancelled());
    worker.await.unwrap();
    assert!(episode.proof(&k, false).is_none());
    supervisor.worker_effects_settled(&plan);
    assert!(
        episode
            .proof(&k, false)
            .unwrap()
            .starts_with("worker-stop:")
    );
    for field in ["generation", "sessionId", "attemptId", "followUpEpoch"] {
        let mut stale = json!(k);
        stale[field] = if field == "followUpEpoch" {
            json!(1)
        } else {
            json!("stale")
        };
        assert!(
            episode
                .proof(&serde_json::from_value(stale).unwrap(), false)
                .is_none()
        );
    }
}

#[cfg(all(
    test,
    feature = "test-fixtures",
    any(target_os = "macos", target_os = "linux")
))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adr160_stop_abandon_restart_and_owner_reconciliation() {
    use super::isolation_tests::{Fixture, init};
    use crate::worktree::workbench::{Tree, guard_path};
    use tokio::sync::oneshot;
    for mode in ["stop", "timeout", "abandon"] {
        let f = Fixture::new();
        init(f.workspace.path());
        let ws = &f.scope;
        let (summary, plan) = f.spawn("worktree", None, None);
        let session = &summary.session_id;
        let sup = f.host.supervisor();
        let home = sup.data_home.clone();
        let view = sup.worker_view(&plan).unwrap();
        let registration = sup
            .register_episode(&plan, &CancellationToken::new())
            .unwrap();
        let token = registration.0.cancel.child_token();
        let root = PathBuf::from(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
        let (ready, started) = oneshot::channel();
        let (release, drain) = oneshot::channel();
        let producer = Arc::clone(f.host.runner().supervisor());
        let current = plan.clone();
        let child = tokio::spawn(async move {
            // Hold the managed child alive across the stop deadline, then
            // allow its actual guardian to terminate and reap the tree.
            let signal = CancellationToken::new();
            let wait = async {
                registration.0.cancel.cancelled().await;
                if mode != "stop" {
                    let _ = drain.await;
                }
                signal.cancel();
            };
            let (result, ()) = tokio::join!(
                registration
                    .0
                    .processes
                    .fixture_worker(&root, ready, signal.clone()),
                wait
            );
            result.unwrap();
            producer.worker_effects_settled(&current);
            drop(registration);
        });
        started.await.unwrap();
        assert_eq!(
            sup.cleanup_worktree(ws, session, true, false)
                .unwrap_err()
                .code,
            "worktree_cleanup_not_admitted"
        );
        let result = sup
            .stop_worker(ws, &view, 1, "owner request", mode == "abandon")
            .unwrap();
        assert!(token.is_cancelled());
        assert_eq!(result["generation"], view["generation"]);
        let fenced = mode != "stop";
        assert_eq!(result["fenced"], fenced);
        if fenced {
            assert_eq!(result["disposition"], "abandoned");
            assert!(result["stopProofRef"].is_null());
            assert_eq!(
                sup.reconcile_worker_fence(ws, session).unwrap_err().code,
                "OUTCOME_UNKNOWN"
            );
            release.send(()).unwrap();
        } else {
            assert_eq!(result["disposition"], "stopped");
            assert!(result["stopProofRef"].is_string());
        }
        child.await.unwrap();
        let latest = sup.read_plan(&summary.plan_id).unwrap();
        let receipt = sup.worker_view(&latest).unwrap();
        assert!(receipt["stopProofRef"].is_string());
        assert_eq!(receipt["fenced"], fenced);
        let expected = receipt["version"].as_u64().unwrap();
        assert_eq!(
            sup.stop_worker(ws, &receipt, 1, "stale", true)
                .unwrap_err()
                .code,
            "VERSION_CONFLICT"
        );
        assert_eq!(
            sup.stop_worker(ws, &receipt, expected, "again", true)
                .unwrap_err()
                .code,
            if fenced {
                "WORKTREE_FENCED"
            } else {
                "ALREADY_TERMINAL"
            }
        );
        if !fenced {
            continue;
        }
        f.host.close();
        let restarted = crate::NativeProjectHost::new(&home, "test", Some(4)).unwrap();
        restarted.ensure_lease(ws).unwrap();
        let host = restarted.supervisor();
        let plan = host.read_plan(&summary.plan_id).unwrap();
        assert_eq!(
            host.authorize_plan(&plan).unwrap_err().code,
            "WORKTREE_FENCED"
        );
        assert_eq!(
            host.guard_handoff_plan(&plan).unwrap_err().code,
            "WORKTREE_FENCED"
        );
        assert_eq!(
            host.handoff_worktree(ws, session, true).err().unwrap().code,
            "WORKTREE_FENCED"
        );
        assert_eq!(
            host.message_session(ws, session, "continue", "followup", true)
                .err()
                .unwrap()
                .code,
            "WORKTREE_FENCED"
        );
        let b = &plan["deliveryBinding"];
        let path = Path::new(b["worktreePath"].as_str().unwrap());
        assert_eq!(
            guard_path(
                &home,
                path,
                Path::new(b["repoCommonDir"].as_str().unwrap()),
                b["branch"].as_str().unwrap()
            )
            .unwrap_err()
            .code,
            "WORKTREE_FENCED"
        );
        crate::verifier::delegated_access(&home, ws).unwrap();
        let revision = peer_store::PolicyStore::new(&home)
            .read_existing(ws)
            .unwrap()
            .revision;
        let preview = || {
            let p = host.read_plan(&summary.plan_id).unwrap();
            let tree = Tree {
                binding: host.index_binding(&p).unwrap().unwrap(),
                plan: p,
            };
            let v = host
                .preview_tree(ws, "owner", revision, &tree, "safe")
                .unwrap();
            json!({"worktreeId":tree.binding.id,"expectedVersion":tree.binding.version,"previewId":v["previewId"],"force":true})
        };
        let before = preview();
        assert_eq!(
            host.cleanup_worktree(ws, session, true, false)
                .unwrap_err()
                .code,
            "WORKTREE_FENCED"
        );
        assert!(path.is_dir());
        assert_eq!(
            host.clean_tree(ws, "owner", revision, &before, "blocked")
                .unwrap_err()
                .code,
            "WORKTREE_FENCED"
        );
        let reconciled = host.reconcile_worker_fence(ws, session).unwrap().unwrap();
        assert_eq!(reconciled["worker"]["disposition"], "abandoned");
        assert_eq!(reconciled["worker"]["fenced"], false);
        assert_eq!(
            reconciled["worker"]["stopProofRef"],
            receipt["stopProofRef"]
        );
        assert_eq!(
            host.clean_tree(ws, "owner", revision, &before, "stale")
                .unwrap_err()
                .code,
            "VERSION_CONFLICT"
        );
        assert_eq!(
            host.clean_tree(ws, "owner", revision, &preview(), "cleanup")
                .unwrap()["targets"][0]["status"],
            "removed"
        );
        assert!(!path.exists());
    }
}

#[cfg(test)]
#[test]
fn transition_worker_tolerates_unregistered_epoch_for_terminal_and_active_matters() {
    use super::isolation_tests::{Fixture, init};

    // Case A: Terminal ("delivered") Matter — unregistered epoch keeps fence, never mutates Matter doc or revision.
    {
        let f = Fixture::new();
        init(f.workspace.path());
        let sup = f.host.supervisor();
        let service = crate::matter::MatterService::new(&sup.data_home);
        let (matter_id, session) =
            crate::matter::tests::reserved(&f.host, &f.scope, f.workspace.path(), "term");
        crate::matter::tests::finish_fixture(
            &service,
            &f.scope,
            &matter_id,
            &session,
            0,
            "finalized",
        );
        let store = super::checkpoint::worker_store(&sup.data_home);
        service.cancel_supervised(sup,&f.scope,true,&json!({"matterId":matter_id,"operationId":"close","reason":"terminal fixture","scope":"matter"})).unwrap();
        let doc_before = store
            .require(&f.scope, peer_store::matter::MatterQuery::get(&matter_id))
            .unwrap();

        let key = WorkerKey {
            session_id: session.clone(),
            follow_up_epoch: 1, // NOT registered in matter_runs
            attempt_id: "att-1".into(),
            run_id: "sess-term-1-att-1".into(),
            generation: "gen-1".into(),
            worktree_id: None,
        };
        let requested = service
            .transition_worker(&f.scope, &key, 1, Stop::Request("stop orphan"))
            .expect("transition_worker must tolerate unregistered epoch");
        assert_eq!(requested.disposition, "stopping");
        assert!(requested.fenced);
        assert_eq!(requested.version, 2);

        let abandoned = service
            .transition_worker(&f.scope, &key, 2, Stop::Abandon("no live episode"))
            .expect("abandon on unregistered epoch must succeed");
        assert_eq!(abandoned.disposition, "abandoned");
        assert!(abandoned.fenced);
        assert_eq!(abandoned.version, 3);

        let persisted = store
            .require(
                &f.scope,
                peer_store::matter::MatterQuery::worker_fence(&key),
            )
            .unwrap()
            .expect("fence must be persisted");
        assert_eq!(persisted.disposition, "abandoned");
        assert!(persisted.fenced);
        assert_eq!(persisted.version, 3);

        let doc_after = store
            .require(&f.scope, peer_store::matter::MatterQuery::get(&matter_id))
            .unwrap();
        assert_eq!(
            doc_after, doc_before,
            "terminal matter doc and revision must stay untouched"
        );
    }

    // Case B: Active Matter — unregistered epoch never acquires authority over the preceding slot.
    {
        let f = Fixture::new();
        init(f.workspace.path());
        let sup = f.host.supervisor();
        let service = crate::matter::MatterService::new(&sup.data_home);
        let (matter_id, session) =
            crate::matter::tests::reserved(&f.host, &f.scope, f.workspace.path(), "act");
        crate::matter::tests::finish_fixture(
            &service,
            &f.scope,
            &matter_id,
            &session,
            0,
            "finalized",
        );
        let store = super::checkpoint::worker_store(&sup.data_home);

        let key = WorkerKey {
            session_id: session.clone(),
            follow_up_epoch: 1, // NOT registered in matter_runs
            attempt_id: "att-act-1".into(),
            run_id: "sess-act-1-att-act-1".into(),
            generation: "gen-act-1".into(),
            worktree_id: None,
        };
        let stopping = service
            .transition_worker(&f.scope, &key, 1, Stop::Request("stop"))
            .unwrap();
        assert!(stopping.fenced);
        let mid_doc = store
            .require(&f.scope, peer_store::matter::MatterQuery::get(&matter_id))
            .unwrap();
        assert_eq!(
            mid_doc["activeRunId"], session,
            "fenced stop must keep activeRunId"
        );

        let reaped = service
            .transition_worker(&f.scope, &key, 2, Stop::Reaped("worker-stop:verified"))
            .unwrap();
        assert!(!reaped.fenced);
        assert_eq!(reaped.disposition, "stopped");
        let final_doc = store
            .require(&f.scope, peer_store::matter::MatterQuery::get(&matter_id))
            .unwrap();
        assert_eq!(
            final_doc, mid_doc,
            "stale stop cannot clear a registered slot"
        );
    }
}

#[cfg(test)]
#[test]
fn stop_worker_handles_orphaned_unregistered_queued_and_stopping_attempt_without_outcome_unknown() {
    use super::isolation_tests::{Fixture, init};

    for pre_stopping in [false, true] {
        let f = Fixture::new();
        init(f.workspace.path());
        let sup = f.host.supervisor();

        let service = crate::matter::MatterService::new(&sup.data_home);
        let (matter_id, session) =
            crate::matter::tests::reserved(&f.host, &f.scope, f.workspace.path(), "orphan");
        crate::matter::tests::finish_fixture(
            &service,
            &f.scope,
            &matter_id,
            &session,
            0,
            "finalized",
        );
        let store = super::checkpoint::worker_store(&sup.data_home);
        service.cancel_supervised(sup,&f.scope,true,&json!({"matterId":matter_id,"operationId":"close","reason":"terminal fixture","scope":"matter"})).unwrap();
        let doc_before = store
            .require(&f.scope, peer_store::matter::MatterQuery::get(&matter_id))
            .unwrap();

        let mut plan = sup.find_plan_by_session(&f.scope, &session).unwrap();
        // Reproduce the exact #11 GoalPlan state: epoch 1 unregistered, executing/queued, no live episode.
        let generation = uuid::Uuid::new_v4().to_string();
        plan["status"] = json!("executing");
        plan["delegationOrigin"]["matterId"] = json!(&matter_id);
        plan["delegationOrigin"]["matterBriefRevision"] = json!(1);
        plan["delegationOrigin"]["matterExecutionMode"] = json!("write");
        plan["delegationOrigin"]["phase"] = json!("queued");
        plan["delegationOrigin"]["followUpEpoch"] = json!(1);
        plan["delegationOrigin"]["executionGeneration"] = json!(&generation);
        plan["handoffRepair"] = json!({
            "requestedAt": now_iso(),
            "targetTip": "deadbeef",
            "followUpEpoch": 1,
        });
        plan["runner"] = json!({"enabled": true, "status": "running", "turnCount": 0});
        if pre_stopping {
            // Pre-fix failed stop_worker left cancellation.phase = "stopping" while SQLite rolled back.
            plan["delegationOrigin"]["workerAdmissionClosed"] = json!(&generation);
            plan["delegationOrigin"]["cancellation"] = json!({
                "phase": "stopping",
                "requestedAt": now_iso(),
                "reason": "previous failed stop",
            });
        }
        assert!(sup.save_plan_json(&plan).is_err());

        // A forged follow-up cannot replace the frozen plan or occupy a new slot.
        let frozen = sup.find_plan_by_session(&f.scope, &session).unwrap();
        assert_eq!(frozen["delegationOrigin"]["followUpEpoch"], 0);
        assert!(
            store
                .require(
                    &f.scope,
                    peer_store::matter::MatterQuery::run(&matter_id, &session, 1)
                )
                .is_err()
        );
        let doc_after = store
            .require(&f.scope, peer_store::matter::MatterQuery::get(&matter_id))
            .unwrap();
        assert_eq!(
            doc_after, doc_before,
            "terminal matter must not be modified by stopping orphan attempt"
        );
    }
}

#[cfg(all(
    feature = "test-fixtures",
    any(target_os = "macos", target_os = "linux")
))]
impl SessionSupervisor {
    /// Seed an owner-closure RPC test with a real, late guardian receipt.
    /// No synthetic proof or direct writes to the fence table.
    pub async fn fixture_abandoned_worker(&self, plan: &Value) -> Value {
        let registration = self
            .register_episode(plan, &CancellationToken::new())
            .unwrap();
        let (ready, started) = tokio::sync::oneshot::channel();
        let key = registration.0.key.clone();
        let child = registration.0.processes.fixture_worker(
            Path::new(plan["deliveryBinding"]["worktreePath"].as_str().unwrap()),
            ready,
            registration.0.cancel.clone(),
        );
        let abandon = async {
            started.await.unwrap();
            self.stop_worker(
                plan["delegationOrigin"]["workspaceId"].as_str().unwrap(),
                &json!(key),
                1,
                "owner request",
                true,
            )
            .unwrap()
        };
        let (result, receipt) = tokio::join!(child, abandon);
        result.unwrap();
        assert_eq!(receipt["fenced"], true);
        self.worker_effects_settled(plan);
        drop(registration);
        self.worker_view(plan).unwrap()
    }
}

#[cfg(test)]
#[test]
fn registered_run_exit_proof_reconciles_without_git_and_cancel_is_independent() {
    use super::isolation_tests::Fixture;
    let f = Fixture::new();
    let ws = &f.scope;
    let sup = f.host.supervisor();
    let svc = crate::matter::MatterService::new(&sup.data_home);
    let store = super::checkpoint::worker_store(&sup.data_home);
    for (op, abandon) in [("reaped", false), ("reconciled", true)] {
        let (matter, session) = crate::matter::tests::reserved(&f.host, ws, f.workspace.path(), op);
        let plan = sup.find_plan_by_session(ws, &session).unwrap();
        assert!(plan["deliveryBinding"]["worktreePath"].is_null());
        let k = worker_key(&plan, None).unwrap();
        let requested = svc
            .transition_worker(ws, &k, 1, Stop::Request("test"))
            .unwrap();
        assert!(requested.fenced);
        if abandon {
            assert!(
                svc.transition_worker(ws, &k, 2, Stop::Abandon("test"))
                    .unwrap()
                    .fenced
            );
        }
        sup.recover_worker_fences(ws);
        assert!(
            store
                .require(
                    ws,
                    peer_store::matter::MatterQuery::has_unreconciled_fence(&matter)
                )
                .unwrap()
        );
        let reply=svc.cancel_supervised(sup,ws,true,&json!({"operationId":format!("cancel-{op}"),"scope":"matter","matterId":matter,"reason":"cancel","cleanupWorktree":true})).unwrap();
        assert_eq!(reply["status"], "cancelled");
        assert_eq!(reply["worktreeCleanup"]["cleaned"], false);
        let ack = svc
            .cancel(
                ws,
                &format!("again-{op}"),
                &matter,
                peer_store::matter::MatterVersions {
                    revision: reply["revision"].as_u64().unwrap(),
                    brief_revision: Some(1),
                },
                "again",
            )
            .unwrap();
        assert_eq!(ack.receipt["cancelSettling"], true);
        assert_eq!(
            sup.authorize_plan(&plan).unwrap_err().code,
            "WORKTREE_FENCED"
        );
        store
            .write(ws, |tx| tx.record_reap(&k, "worker-stop:verified"))
            .unwrap();
        sup.recover_worker_fences(ws);
        let fence = store
            .require(ws, peer_store::matter::MatterQuery::worker_fence(&k))
            .unwrap()
            .unwrap();
        assert!(!fence.fenced, "{fence:?}");
        let run = store
            .require(
                ws,
                peer_store::matter::MatterQuery::run(&matter, &session, 0),
            )
            .unwrap();
        assert_eq!(run["state"], "settled");
        assert_eq!(run["hostStatus"], "cancelled");
        let same = svc
            .transition_worker(
                ws,
                &k,
                fence.version - 1,
                if abandon {
                    Stop::Reconciled("worker-stop:verified")
                } else {
                    Stop::Reaped("worker-stop:verified")
                },
            )
            .unwrap();
        assert_eq!(same.version, fence.version);
    }
}
