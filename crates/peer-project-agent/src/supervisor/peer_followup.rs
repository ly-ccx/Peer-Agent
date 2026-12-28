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
        if !matches!(
            req.origin.sender,
            peer_contract::delivery_receipt::FollowupSender::LocalOwner { .. }
        ) {
            return Err(E::SessionOwned);
        }
        self.submit_followup(req, || self.worker_episodes.try_lock().ok())
    }

    /// Remote callers must also pin their own authenticated connection. The
    /// sender pin can only narrow admission. It never selects a receiver.
    pub fn submit_bound_matter_followup<G>(
        &self,
        req: &MatterFollowup,
        hold_sender: impl FnOnce() -> Option<G>,
    ) -> Stored<FollowupReceipt> {
        if !matches!(
            req.origin.sender,
            peer_contract::delivery_receipt::FollowupSender::Desktop { .. }
        ) {
            return Err(E::SessionOwned);
        }
        self.submit_followup(req, hold_sender)
    }

    fn submit_followup<G>(
        &self,
        req: &MatterFollowup,
        hold_sender: impl FnOnce() -> Option<G>,
    ) -> Stored<FollowupReceipt> {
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
        let metadata = serde_json::from_value::<
            Vec<peer_contract::worker_delivery::QueuedAttachmentMeta>,
        >(serde_json::to_value(&req.attachments)?)?;
        super::delivery::validate_delivery_security(home, ws, &req.text, &metadata)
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
        if !original.matches_episode(&episode.key) {
            return Err(E::SessionOwned);
        }
        store.admit_peer_followup(
            original,
            req,
            start.peer_endpoint().ok_or(E::SessionOwned)?,
            |image| verified_image(home, ws, image),
            || {
                Some((
                    self.transitions.try_lock().ok()?,
                    episode.try_hold_policy(home, ws, true)?,
                    start.try_hold_peer()?,
                    hold_sender()?,
                ))
            },
        )
    }
}

pub(super) fn verified_image(
    home: &std::path::Path,
    ws: &str,
    image: &peer_contract::delivery_receipt::FollowupImage,
) -> Stored<Vec<u8>> {
    let item = crate::attachments::normalize_user_upload(&serde_json::to_value(image)?)
        .map_err(|_| E::Invalid)?;
    if item["id"] != image.id
        || item["name"] != image.name
        || item["dataUrl"] != image.data_url
        || item["size"] != image.size_bytes
        || item["mimeType"] != image.mime_type
    {
        return Err(E::Invalid);
    }
    crate::attachments::read_verified_attachment_bytes(home, ws, &item)
        .map(|(_, bytes)| bytes)
        .map_err(|_| E::Invalid)
}

use peer_contract::delivery_receipt::FollowupDecision;
use peer_store::matter::v10::StandaloneQuestion;

impl SessionSupervisor {
    pub fn read_standalone_followup(
        &self,
        workspace: &str,
        session: &str,
        operation: &str,
    ) -> Stored<Option<FollowupDecision>> {
        worker_store(&self.data_home).require(
            workspace,
            MatterQuery::standalone_answer(session.into(), operation.into()),
        )
    }

    pub fn submit_standalone_followup(&self, q: &StandaloneQuestion) -> Stored<FollowupDecision> {
        let home = &self.data_home;
        let ws = &q.workspace;
        let store = worker_store(home);
        if let Some(answer) = store.require(ws, MatterQuery::replay_standalone(q)?)? {
            return Ok(answer);
        }
        let metadata = serde_json::from_value::<
            Vec<peer_contract::worker_delivery::QueuedAttachmentMeta>,
        >(serde_json::to_value(&q.attachments)?)?;
        super::delivery::validate_delivery_security(home, ws, &q.text, &metadata)
            .map_err(|_| E::Invalid)?;
        let ep = self
            .followup_episode(&q.session, 0)
            .ok_or(E::SessionOwned)?;
        let start = ep.launch().ok_or(E::SessionOwned)?;
        let observed = ep.peer_receiver(self, ws).ok_or(E::SessionOwned)?;
        let original = self
            .standalone_followup(ws, &q.session, 0)
            .ok_or(E::SessionOwned)?;
        if !original.matches_episode(&ep.key) || !original.matches_receiver(&observed) {
            return Err(E::SessionOwned);
        }
        store.admit_standalone_question(
            q,
            &original.plan,
            start.peer_endpoint().ok_or(E::SessionOwned)?,
            |image| verified_image(home, ws, image),
            || {
                Some((
                    self.try_hold_standalone(&original)?,
                    ep.try_hold_policy(home, ws, true)?,
                    start.try_hold_peer()?,
                    self.worker_episodes.try_lock().ok()?,
                ))
            },
        )
    }
}
