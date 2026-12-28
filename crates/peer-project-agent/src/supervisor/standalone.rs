//! The original creator keeps its operation across an ambiguous call. A
//! durable intent or a plan on disk can never be promoted into a launch.
#[cfg(test)]
use super::peer_opening::{CUT, Cut};
use super::plan_repository::StandaloneFollowup;
use super::*;

use peer_runtime::{
    capability::CapabilityError,
    conversation_host::{OpeningDestination, PeerOpening},
    manifest::RuntimeInstanceStore,
};
use peer_store::matter::v10::{OpeningBody, StandaloneStart};

pub(super) struct Prior {
    start: Arc<peer_runtime::manifest::WorkerStart>,
    key: peer_store::matter::worktree_fences::WorkerKey,
    execution: peer_protocol::ConversationExecution,
}
pub(super) struct Pending {
    pub winner: (peer_store::matter::v10::StandaloneWinner, String),
    pub prior: Prior,
}
pub(super) struct Creation {
    pub(super) request: SpawnSessionRequest,
    pub(super) operation: OnceLock<String>,
}
impl Creation {
    pub(super) fn new(request: SpawnSessionRequest) -> Self {
        Self {
            request,
            operation: OnceLock::new(),
        }
    }
}
pub(super) fn lost() -> ProjectError {
    ProjectError::code("worker_delivery_unconfirmed")
}
pub(super) fn isolated(plan: &Value) -> bool {
    let o = &plan["delegationOrigin"];
    o["matterId"].is_null() && o["workerRuntimeSelection"]["origin"].is_object()
}

impl SessionSupervisor {
    // Called under the original transition lock, after the verified Host exit
    // but before the terminal plan and parent notification.
    pub(super) fn advance_standalone(
        &self,
        plan: &Value,
        exit: &peer_store::matter::v10::StandaloneExit,
        episode: &worker_fence::Episode,
        budget: (u64, u64),
    ) -> Result<Option<Pending>, ProjectError> {
        let ws = plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .ok_or_else(lost)?;
        let snapshot = self.confirm_standalone(plan)?;
        if !snapshot.matches_episode(&episode.key) {
            return Err(lost());
        }
        let execution = self.load_worker_checkpoint(plan)?.ok_or_else(lost)?;
        let store = checkpoint::worker_store(&self.data_home);
        #[cfg(test)]
        if CUT.get() == Cut::DropIssued {
            episode.cancel.cancel()
        }
        let settle = || {
            store.finish_standalone_turn(&snapshot.plan, exit, budget, || {
                Some((
                    snapshot.pin()?,
                    episode.try_hold_policy(&self.data_home, ws, true)?,
                ))
            })
        };
        let Some((claim, next)) = settle().map_err(|_| lost())? else {
            return Ok(None);
        };
        #[cfg(test)]
        if CUT.get() == Cut::Repeat {
            assert!(settle().is_err());
        }
        #[cfg(test)]
        if CUT.get() == Cut::LoseClaim {
            return Err(lost());
        }
        let prior = Prior {
            start: episode.launch().ok_or_else(lost)?,
            key: episode.key.clone(),
            execution,
        };
        self.write_locked_plan(
            &next,
            plan["planId"].as_str().ok_or_else(lost)?,
            snapshot.pin().ok_or_else(lost)?,
        )?;
        let published = self.confirm_standalone(&next)?;
        Ok(Some(Pending {
            winner: (claim, crate::sha256_json(&published.plan)),
            prior,
        }))
    }

    pub(super) fn pin_standalone_selection(&self, plan: &Value) -> Option<impl Sized + use<>> {
        let o = &plan["delegationOrigin"];
        let (bot, policy, profile) = self
            .profiles
            .try_hold_worker_registration(o["workspaceId"].as_str()?)?;
        if session_status::plan_approval_required(&policy, true) {
            return None;
        }
        let origin = serde_json::from_value(o["workerRuntimeSelection"]["origin"].clone()).ok()?;
        let catalog = RuntimeInstanceStore::new(&self.data_home)
            .try_hold_worker_origin(&origin, &bot)
            .ok()?;
        Some((profile, catalog))
    }
    pub(super) fn confirm_standalone(
        &self,
        plan: &Value,
    ) -> Result<StandaloneFollowup, ProjectError> {
        let o = &plan["delegationOrigin"];
        let sid = o["sessionId"].as_str().ok_or_else(lost)?;
        let snapshot = self
            .standalone_followup(o["workspaceId"].as_str().ok_or_else(lost)?, sid, 0)
            .ok_or_else(lost)?;
        let mut original = snapshot.plan.clone();
        original
            .as_object_mut()
            .ok_or_else(lost)?
            .remove("sessionExecution");
        let mut expected = plan.clone();
        expected
            .as_object_mut()
            .ok_or_else(lost)?
            .remove("sessionExecution");
        let source = self
            .conversations
            .read_committed_message(sid, &format!("brief-{sid}"))?
            .history
            .messages;
        if original != expected
            || source.len() != 1
            || source[0]["content"] != plan["goal"]
            || source[0]["senderKind"] != "task_brief"
            || source[0]["attachments"] != json!([])
        {
            return Err(lost());
        }
        Ok(snapshot)
    }
    pub(super) fn take_standalone(
        &self,
        plan: &Value,
        ep: &worker_fence::Episode,
        (claim, published): (peer_store::matter::v10::StandaloneWinner, String),
        prior: Option<Prior>,
    ) -> Result<StandaloneStart, ProjectError> {
        let snapshot = self.confirm_standalone(plan)?;
        if !snapshot.matches_episode(&ep.key) || crate::sha256_json(&snapshot.plan) != published {
            return Err(lost());
        }
        let ws = plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .ok_or_else(lost)?;
        if let Some(previous) = prior {
            if self.load_worker_checkpoint(plan)?.as_ref() != Some(&previous.execution) {
                return Err(lost());
            }
            #[cfg(test)]
            match CUT.get() {
                Cut::RotateClaim => {
                    let catalog = RuntimeInstanceStore::new(&self.data_home);
                    let id =
                        plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["instanceId"]
                            .as_str()
                            .unwrap();
                    catalog
                        .begin_login(id, catalog.list().unwrap().revision)
                        .unwrap();
                }
                Cut::StopIssued => ep.cancel.cancel(),
                _ => {}
            }
            return claim
                .start(
                    &checkpoint::worker_store(&self.data_home),
                    ws,
                    &snapshot.plan,
                    || {
                        let pin = self.try_hold_standalone(&snapshot)?;
                        if ep.cancel.is_cancelled()
                            || ep.closed.load(std::sync::atomic::Ordering::Acquire)
                        {
                            return None;
                        }
                        let (bot, policy, profile) =
                            self.profiles.try_hold_worker_registration(ws)?;
                        if session_status::plan_approval_required(&policy, true) {
                            return None;
                        }
                        let catalog = RuntimeInstanceStore::new(&self.data_home)
                            .try_hold_worker_start(&previous.start, &previous.key, ws, &bot)
                            .ok()?;
                        Some((pin, profile, catalog))
                    },
                )
                .map_err(|_| lost());
        }
        claim
            .start(
                &checkpoint::worker_store(&self.data_home),
                ws,
                &snapshot.plan,
                || {
                    let pin = self.try_hold_standalone(&snapshot)?;
                    if ep.cancel.is_cancelled()
                        || ep.closed.load(std::sync::atomic::Ordering::Acquire)
                    {
                        return None;
                    }
                    Some((pin, self.pin_standalone_selection(plan)?))
                },
            )
            .map_err(|_| lost())
    }
}

pub(super) struct Opening {
    pub home: PathBuf,
    pub workspace: String,
    pub snapshot: StandaloneFollowup,
    pub transitions: Arc<Mutex<()>>,
    pub episode: worker_fence::Episode,
    pub command: Mutex<Option<(StandaloneStart, OpeningBody)>>,
}
impl PeerOpening for Opening {
    fn deliver(&self, destination: OpeningDestination<'_, '_>) -> Result<(), CapabilityError> {
        let lost = CapabilityError("worker_delivery_unconfirmed");
        let (start, body) = self
            .command
            .try_lock()
            .map_err(|_| lost)?
            .take()
            .ok_or(lost)?;
        let ws = &self.workspace;
        let store = checkpoint::worker_store(&self.home);
        let hold = || {
            Some((
                self.transitions.try_lock().ok()?,
                self.snapshot.pin()?,
                self.episode.try_hold_policy(&self.home, ws, true)?,
            ))
        };
        #[cfg(test)]
        let continued = start.previous().is_some();
        let body = body.for_standalone(&start, &store, ws).map_err(|_| lost)?;
        let issue = destination.issue_standalone(&store, ws, start, &body, hold)?;
        let used = destination.consume(&store, ws, issue, hold)?;
        #[cfg(test)]
        if continued && CUT.get() == Cut::StopConsumed {
            self.episode.cancel.cancel()
        }
        destination.receive(&store, ws, used, body, hold)?;
        #[cfg(test)]
        if continued && CUT.get() == Cut::LostReply {
            return Err(lost);
        }
        Ok(())
    }
}
