//! The original creator keeps its operation across an ambiguous call. A
//! durable intent or a plan on disk can never be promoted into a launch.
use super::plan_repository::StandaloneFollowup;
use super::*;
use peer_runtime::{
    capability::CapabilityError,
    conversation_host::{OpeningDestination, PeerOpening},
    manifest::RuntimeInstanceStore,
};
use peer_store::matter::v10::{OpeningBody, StandaloneStart};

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
    pub(super) fn require_empty_standalone_queue(&self, origin: &Value) -> Result<(), ProjectError> {
        let workspace = origin["workspaceId"].as_str().ok_or_else(lost)?;
        let session = origin["sessionId"].as_str().ok_or_else(lost)?;
        let bot = origin["workerRuntimeSelection"]["origin"]["bot"]
            .as_str()
            .ok_or_else(lost)?;
        let queue = checkpoint::worker_store(&self.data_home)
            .require(
                workspace,
                peer_store::matter::MatterQuery::scoped_standalone_queue(bot.into(), session.into()),
            )
            .map_err(|_| lost())?;
        if queue.head.is_some() || !queue.items.is_empty() {
            return Err(lost());
        }
        Ok(())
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
    ) -> Result<StandaloneStart, ProjectError> {
        let snapshot = self.confirm_standalone(plan)?;
        if !snapshot.matches_episode(&ep.key) || crate::sha256_json(&snapshot.plan) != published {
            return Err(lost());
        }
        let ws = plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .ok_or_else(lost)?;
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
        let issue = destination.issue_standalone(&store, ws, start, &body, hold)?;
        let used = destination.consume(&store, ws, issue, hold)?;
        destination.receive(&store, ws, used, body, hold)
    }
}
