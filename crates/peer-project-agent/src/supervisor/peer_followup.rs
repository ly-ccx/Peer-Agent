//! Owner follow-ups in the isolated live Peer Host. No fallback to the old
//! generic send, no retries and no new execution on receipt lookup.
use super::{SessionSupervisor, checkpoint::worker_store};
use peer_contract::delivery_receipt::{FollowupKey, FollowupReceipt, MatterFollowup};
use peer_store::matter::{MatterQuery, MatterStoreError as E, MatterStoreResult as Stored};

impl SessionSupervisor {
    pub fn read_matter_followup(&self, key: &FollowupKey) -> Stored<Option<FollowupReceipt>> {
        worker_store(&self.data_home).require(
            &key.workspace_id,
            MatterQuery::original_followup(key.clone()),
        )
    }

    pub fn submit_matter_followup(&self, req: &MatterFollowup) -> Stored<FollowupReceipt> {
        let k = &req.origin.key;
        let ws = &k.workspace_id;
        let home = &self.data_home;
        let store = worker_store(home);
        if !req.valid() {
            return Err(E::Invalid);
        }
        if let Some(receipt) = store.require(ws, MatterQuery::replay_followup(req)?)? {
            return Ok(receipt);
        }
        if !peer_runtime::manifest::RuntimeInstanceStore::new(home)
            .requires_worker_origin()
            .map_err(|_| E::SessionOwned)?
        {
            return Err(E::SessionOwned);
        }
        super::delivery::validate_delivery_security(home, ws, &req.text, &[])
            .map_err(|_| E::Invalid)?;
        let episode = self
            .followup_episode(&k.session_id, 0)
            .ok_or(E::SessionOwned)?;
        let start = episode.launch().ok_or(E::SessionOwned)?;
        let observed = episode.peer_receiver(self, ws).ok_or(E::SessionOwned)?;
        let original = store.require(
            ws,
            MatterQuery::peer_worker_followup(
                &k.matter_id,
                &k.session_id,
                0,
                observed.execution.conversation_id,
                observed.admission,
            ),
        )?;
        if !original.matches_episode(&episode.key) || !req.attachments.is_empty() {
            return Err(E::SessionOwned);
        }
        store.admit_peer_followup(
            original,
            req,
            start.peer_endpoint().ok_or(E::SessionOwned)?,
            || {
                Some((
                    self.transitions.try_lock().ok()?,
                    episode.try_hold_policy(home, ws, true)?,
                    start.try_hold_peer()?,
                ))
            },
        )
    }
}
