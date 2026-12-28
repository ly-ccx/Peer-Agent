//! The supervisor owns the original prompt. Its actual, already-bound Host
//! asks for this one command. No persisted reference can construct another.
use super::*;
use peer_runtime::{
    capability::CapabilityError,
    conversation_host::{OpeningDestination, PeerOpening},
};
use peer_store::matter::MatterQuery;

pub(super) struct Opening {
    pub home: PathBuf,
    pub run: String,
    pub token: i64,
    pub lost: CancellationToken,
    pub transitions: Arc<Mutex<()>>,
    pub episode: worker_fence::Episode,
    pub workspace: String,
    pub matter: String,
    pub admission: Value,
    pub body: Mutex<Option<peer_store::matter::v10::OpeningBody>>,
}

impl PeerOpening for Opening {
    fn deliver(&self, destination: OpeningDestination<'_, '_>) -> Result<(), CapabilityError> {
        let lost = CapabilityError("worker_delivery_unconfirmed");
        let body = self.body.try_lock().map_err(|_| lost)?.take().ok_or(lost)?;
        let key = &self.episode.key;
        let store = checkpoint::worker_store(&self.home);
        let ws = &self.workspace;
        let observe = || {
            store
                .require(
                    ws,
                    MatterQuery::peer_worker_followup(
                        &self.matter,
                        &key.session_id,
                        key.follow_up_epoch,
                        destination.identity().conversation_id.clone(),
                        self.admission.clone(),
                    ),
                )
                .map_err(|_| lost)
        };
        let original = observe()?;
        if !original.matches_episode(key) || !original.matches_claim(&self.run, self.token) {
            return Err(lost);
        }
        let body = if original.is_claimed_turn() {
            body.claimed(&original, &store, ws).map_err(|_| lost)?
        } else {
            body
        };
        let hold = || {
            Some((
                (!self.lost.is_cancelled()).then_some(())?,
                self.transitions.try_lock().ok()?,
                self.episode.try_hold_policy(&self.home, ws, true)?,
            ))
        };
        let issue = destination.issue(&store, ws, original, &body, hold)?;
        #[cfg(test)]
        match CUT.get() {
            Cut::DropIssued => return Err(lost),
            Cut::StopIssued => self.episode.cancel.cancel(),
            Cut::Repeat => {
                // Re-enter with the *same* Host, claim, receiver and content.
                assert!(
                    destination
                        .issue(&store, ws, observe()?, &body, hold)
                        .is_err()
                );
            }
            _ => {}
        }
        let consumed = destination.consume(&store, ws, issue, hold)?;
        #[cfg(test)]
        match CUT.get() {
            Cut::StopConsumed => self.episode.cancel.cancel(),
            Cut::RotateConsumed => {
                let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(&self.home);
                let instance = self.admission["identity"]["runtimeInstanceId"]
                    .as_str()
                    .unwrap();
                catalog
                    .begin_login(instance, catalog.list().unwrap().revision)
                    .unwrap();
            }
            _ => {}
        }
        destination.receive(&store, ws, consumed, body, hold)?;
        #[cfg(test)]
        if CUT.get() == Cut::LostReply {
            return Err(lost);
        }
        Ok(())
    }
}

// Negative cuts only, on the current-thread fixture. They cannot supply an
// identity, a command, a consumption result or an acknowledgment.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cut {
    None,
    DropIssued,
    StopIssued,
    StopConsumed,
    BeforeAck,
    RotateConsumed,
    Repeat,
    LostReply,
    PartialPlan,
    LostSelection,
    DropStandalone,
    LoseClaim,
    RotateClaim,
    RepeatStart,
}
#[cfg(test)]
thread_local! {
    pub(super) static CUT: std::cell::Cell<Cut> = const {std::cell::Cell::new(Cut::None)};
}

// Not constructible from a resumed plan, a queue snapshot or a replayed exit.
pub(super) struct PendingTurn {
    pub claim: peer_store::matter::v10::NextTurn,
    pub prior: Arc<peer_runtime::manifest::WorkerStart>,
    pub key: peer_store::matter::worktree_fences::WorkerKey,
}

impl PendingTurn {
    pub(super) fn preflight(
        self,
        supervisor: &SessionSupervisor,
        episode: &worker_fence::Episode,
        plan: &Value,
        workspace: &str,
    ) -> Result<peer_store::matter::v10::StartedTurn, ProjectError> {
        let lost = || ProjectError::code("worker_delivery_unconfirmed");
        let home = &supervisor.data_home;
        let previous = supervisor.load_worker_checkpoint(plan)?.ok_or_else(lost)?;
        #[cfg(test)]
        match CUT.get() {
            Cut::LoseClaim => return Err(lost()),
            Cut::RotateClaim => {
                let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(home);
                let id =
                    plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["instanceId"]
                        .as_str()
                        .unwrap();
                catalog
                    .begin_login(id, catalog.list().unwrap().revision)
                    .unwrap();
            }
            _ => {}
        }
        let consume = |key| {
            self.claim
                .consume(
                    &checkpoint::worker_store(home),
                    key,
                    plan["checkpointVersion"].as_u64().ok_or_else(lost)?,
                    &previous,
                    || {
                        let transition = supervisor.transitions.try_lock().ok()?;
                        if episode.cancel.is_cancelled()
                            || episode.closed.load(std::sync::atomic::Ordering::Acquire)
                        {
                            return None;
                        }
                        let (bot, policy, profile) = crate::BotProfileStore::new(home)
                            .try_hold_worker_registration(workspace)?;
                        if super::session_status::plan_approval_required(&policy, true) {
                            return None;
                        }
                        let catalog = peer_runtime::manifest::RuntimeInstanceStore::new(home)
                            .try_hold_worker_start(&self.prior, &self.key, workspace, &bot)
                            .ok()?;
                        Some((transition, profile, catalog))
                    },
                )
                .map_err(|_| lost())
        };
        #[cfg(test)]
        if CUT.get() == Cut::RepeatStart {
            assert!(consume(&self.key).is_err());
        }
        let started = consume(&episode.key)?;
        #[cfg(test)]
        if CUT.get() == Cut::RepeatStart {
            assert!(consume(&episode.key).is_err());
        }
        Ok(started)
    }
}

// Present the identical verdict twice. Only the original confirmed winner
// may proceed. The second caller cannot turn a receipt back into a launch.
#[cfg(test)]
pub(super) fn race_settlement<'a>(
    finish: impl Fn(
        peer_store::matter::v10::WorkerFollowup,
        peer_store::matter::v10::Evidence<'a>,
    ) -> Result<Option<peer_store::matter::v10::NextTurn>, ProjectError>
    + Sync,
    original: peer_store::matter::v10::WorkerFollowup,
    second: peer_store::matter::v10::WorkerFollowup,
    evidence: peer_store::matter::v10::Evidence<'a>,
) -> Result<Option<peer_store::matter::v10::NextTurn>, ProjectError> {
    let duplicate = peer_store::matter::v10::Evidence {
        evidence_refs: evidence.evidence_refs.clone(),
        ..evidence
    };
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            barrier.wait();
            finish(second, duplicate)
        });
        barrier.wait();
        let first = finish(original, evidence);
        let second = other.join().unwrap();
        match (first, second) {
            (Ok(Some(token)), Err(_)) | (Err(_), Ok(Some(token))) => {
                eprintln!("concurrent finalization: one confirmed handoff and one refusal");
                Ok(Some(token))
            }
            _ => panic!("exactly one finalizer must win"),
        }
    })
}
