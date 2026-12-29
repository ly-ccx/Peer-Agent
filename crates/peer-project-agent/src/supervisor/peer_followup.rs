//! Owner follow-ups in the isolated live Peer Host. No fallback to the old
//! generic send, no retries and no new execution on receipt lookup.
use super::{SessionSupervisor, checkpoint::worker_store};
mod tray;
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

use peer_contract::delivery_receipt::{
    FollowupDecision, FollowupImage, FollowupPlan, FollowupSubject, FollowupTarget,
    StandaloneFollowup, StandaloneKey, StandaloneReceipt,
};
use peer_store::matter::v10::StandaloneQuestion;

enum Question<'a> {
    Local(&'a StandaloneQuestion),
    Desktop(&'a StandaloneFollowup),
}

impl SessionSupervisor {
    /// No plan lookup on replay. This read is only for attaching the editor
    /// to an original, already running, isolated native receiver.
    pub fn observe_followup_plan(&self, subject: &FollowupSubject) -> Stored<FollowupPlan> {
        let home = &self.data_home;
        let ws = &subject.workspace_id;
        if !subject.valid()
            || !peer_runtime::manifest::RuntimeInstanceStore::new(home)
                .requires_worker_origin()
                .map_err(|_| E::SessionOwned)?
        {
            return Err(E::SessionOwned);
        }
        let ep = self
            .followup_episode(&subject.session_id, 0)
            .ok_or(E::SessionOwned)?;
        let observed = ep.peer_receiver(self, ws).ok_or(E::SessionOwned)?;
        let query = match subject.target {
            FollowupTarget::MatterRun { .. } => MatterQuery::running_matter_followup(
                subject.clone(),
                observed.execution.conversation_id,
                observed.admission,
            ),
            FollowupTarget::StandaloneWorker => {
                let snapshot = self
                    .standalone_followup(ws, &subject.session_id, 0)
                    .ok_or(E::SessionOwned)?;
                if !snapshot.matches_episode(&ep.key) || !snapshot.matches_receiver(&observed) {
                    return Err(E::SessionOwned);
                }
                MatterQuery::running_standalone_followup(subject.clone(), &snapshot.plan)?
            }
        };
        let answer = worker_store(home).require(ws, query)?;
        if !answer.matches(subject)
            || ep.key.generation != answer.execution_generation
            || ep.key.attempt_id != answer.attempt_id
            || ep.key.run_id != subject.session_id
            || ep.try_hold_policy(home, ws, true).is_none()
        {
            return Err(E::SessionOwned);
        }
        Ok(answer)
    }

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
        if let Some(answer) = worker_store(&self.data_home)
            .require(&q.workspace, MatterQuery::replay_standalone(q)?)?
        {
            return Ok(answer);
        }
        self.admit_question(Question::Local(q), || self.worker_episodes.try_lock().ok())
    }

    pub fn read_bound_standalone_followup(
        &self,
        key: &StandaloneKey,
    ) -> Stored<Option<StandaloneReceipt>> {
        worker_store(&self.data_home).require(
            &key.subject.workspace_id,
            MatterQuery::desktop_standalone_answer(key.clone()),
        )
    }

    pub fn submit_bound_standalone_followup<G>(
        &self,
        req: &StandaloneFollowup,
        hold_sender: impl FnOnce() -> Option<G>,
    ) -> Stored<StandaloneReceipt> {
        if !req.origin.valid()
            || !FollowupImage::valid_message(&req.text, &req.attachments)
            || req.origin.content_sha256
                != peer_protocol::delivery_receipt::followup_digest(&req.text, &req.attachments)
            || !peer_runtime::manifest::RuntimeInstanceStore::new(&self.data_home)
                .requires_worker_origin()
                .map_err(|_| E::SessionOwned)?
        {
            return Err(E::Invalid);
        }
        if let Some(answer) = self.read_bound_standalone_followup(&req.origin.key())? {
            return if answer.origin == req.origin {
                Ok(answer)
            } else {
                Err(E::OperationConflict)
            };
        }
        let decision = self.admit_question(Question::Desktop(req), hold_sender)?;
        Ok(StandaloneReceipt {
            origin: req.origin.clone(),
            decision,
        })
    }

    fn admit_question<G>(
        &self,
        question: Question<'_>,
        hold_sender: impl FnOnce() -> Option<G>,
    ) -> Stored<FollowupDecision> {
        let home = &self.data_home;
        let (ws, session, text, attachments) = match question {
            Question::Local(q) => (&q.workspace, &q.session, &q.text, &q.attachments),
            Question::Desktop(req) => {
                let s = &req.origin.plan.subject;
                (&s.workspace_id, &s.session_id, &req.text, &req.attachments)
            }
        };
        let metadata = serde_json::from_value::<
            Vec<peer_contract::worker_delivery::QueuedAttachmentMeta>,
        >(serde_json::to_value(attachments)?)?;
        super::delivery::validate_delivery_security(home, ws, text, &metadata)
            .map_err(|_| E::Invalid)?;
        let ep = self.followup_episode(session, 0).ok_or(E::SessionOwned)?;
        let start = ep.launch().ok_or(E::SessionOwned)?;
        let observed = ep.peer_receiver(self, ws).ok_or(E::SessionOwned)?;
        let original = self
            .standalone_followup(ws, session, 0)
            .ok_or(E::SessionOwned)?;
        if !original.matches_episode(&ep.key) || !original.matches_receiver(&observed) {
            return Err(E::SessionOwned);
        }
        let hold = || {
            Some((
                self.try_hold_standalone(&original)?,
                ep.try_hold_policy(home, ws, true)?,
                start.try_hold_peer()?,
                hold_sender()?,
            ))
        };
        let store = worker_store(home);
        let endpoint = start.peer_endpoint().ok_or(E::SessionOwned)?;
        let decode = |image: &FollowupImage| verified_image(home, ws, image);
        match question {
            Question::Local(q) => {
                store.admit_standalone_question(q, &original.plan, endpoint, decode, hold)
            }
            Question::Desktop(req) => store
                .admit_desktop_standalone(req, &original.plan, endpoint, decode, hold)
                .map(|r| r.decision),
        }
    }
}
