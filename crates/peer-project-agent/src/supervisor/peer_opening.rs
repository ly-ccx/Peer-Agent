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
        let hold = || {
            Some((
                (!self.lost.is_cancelled()).then_some(())?,
                self.transitions.try_lock().ok()?,
                self.episode.try_hold_start(&self.home, ws)?,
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
    RotateConsumed,
    Repeat,
    LostReply,
}
#[cfg(test)]
thread_local! {
    pub(super) static CUT: std::cell::Cell<Cut> = const {std::cell::Cell::new(Cut::None)};
}
