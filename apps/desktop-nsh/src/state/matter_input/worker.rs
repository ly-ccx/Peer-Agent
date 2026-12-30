//! Worker clicks. The existing Drafts entry owns the edit and
//! its outstanding originals. Queue observations never write editor text.
use super::*;
use crate::state::{RuntimeSnapshot, send_check::Origin};
#[cfg(feature = "local-acceptance")]
pub(super) mod bound;
#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
mod continuation;
#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
pub(crate) use continuation::Refusal;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, PartialEq)]
pub(crate) struct WorkerInput {
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    continuation: Option<peer_contract::delivery_receipt::ContinuationOrigin>,
    #[cfg(feature = "local-acceptance")]
    observed: Option<Arc<bound::Observed>>,
    instance: u64,
    revision: u64,
    origin: Origin,
    files: Arc<Vec<crate::rpc::ComposerAttachmentPayload>>,
    session: String,
    pub(in crate::state) request: WorkerSendRequest,
}

#[derive(Clone)]
pub(crate) struct Target {
    pub workspace: String,
    pub session: String,
    pub epoch: u64,
    pub task: Option<(String, String)>,
}

impl Target {
    fn matches(&self, s: &RuntimeSnapshot) -> bool {
        if self.session.is_empty() || self.workspace.is_empty() {
            return false;
        }
        if let Some((mid, run)) = &self.task {
            let Some(detail) = s.matter_details.get(mid) else {
                return false;
            };
            let mut runs = detail.runs.iter().filter(|r| r.run_id == *run);
            detail.workspace_id == self.workspace
                && detail.matter_id == *mid
                && !run.is_empty()
                && !detail.is_terminal()
                && !(cfg!(all(feature = "local-daily", target_os = "macos", not(feature = "local-acceptance")))
                    && detail.runs.iter().any(|r| r.session_id == self.session
                        && r.run_id != *run && r.follow_up_epoch >= self.epoch))
                && runs.next().is_some_and(|r| {
                    r.session_id == self.session
                        && r.follow_up_epoch == self.epoch
                        // A read-only research run may receive an owner's
                        // question. Only the bound path can establish that.
                        && (!r.is_read_only || cfg!(feature = "local-acceptance")
                            || (cfg!(all(feature = "local-daily", target_os = "macos", not(feature = "local-acceptance"))) && r.state=="settled"))
                })
                && runs.next().is_none()
        } else {
            let Some(bot) = s.bots.iter().find(|b| b.workspace_id == self.workspace) else {
                return false;
            };
            let mut active = bot
                .active_workers
                .iter()
                .filter(|w| w.session_id == self.session);
            active.next().is_some_and(|w| {
                w.is_standalone
                    && w.matter_id.as_deref().is_none_or(str::is_empty)
                    && w.follow_up_epoch == self.epoch
            }) && active.next().is_none()
        }
    }

    pub(crate) fn ready(&self, projected: &RuntimeSnapshot, bridge: &RuntimeBridge) -> bool {
        let Some(origin) = Origin::capture(projected, &self.workspace) else {
            return false;
        };
        let Some((rpc, _)) = bridge.read_client.get() else {
            return false;
        };
        bridge
            .snapshot
            .lock()
            .is_ok_and(|s| origin.current(&s, rpc) && self.matches(&s))
    }

    pub(crate) fn session_matches(&self, s: &Value) -> bool {
        self.task.is_none()
            || (s["workspaceId"].as_str() == Some(self.workspace.as_str())
                && s["sessionId"].as_str() == Some(self.session.as_str())
                && s["followUpEpoch"].as_u64() == Some(self.epoch))
    }
}

impl WorkerInput {
    pub(crate) fn current(&self, bridge: &RuntimeBridge) -> bool {
        let Ok(s) = bridge.snapshot.lock() else {
            return false;
        };
        let Some((rpc, _)) = bridge.read_client.get() else {
            return false;
        };
        let Some(epoch) = self.request.expected_epoch else {
            return false;
        };
        #[cfg(feature = "local-acceptance")]
        if self.observed.as_ref().is_some_and(|observed| !observed.current(&s, rpc)) {
            return false;
        }
        self.origin.current(&s, rpc)
            && Target {
                workspace: self.request.workspace_id.clone(),
                session: self.session.clone(),
                epoch,
                task: self
                    .request
                    .matter_id
                    .clone()
                    .map(|mid| (mid, self.request.target_id.clone())),
            }
            .matches(&s)
    }
}

impl Draft {
    #[cfg(feature = "local-acceptance")]
    pub(crate) fn append_images(
        &mut self,
        files: Vec<crate::rpc::ComposerAttachmentPayload>,
    ) -> bool {
        if self.mode != Mode::Worker || files.is_empty() || self.files.len() + files.len() > 100 {
            return false;
        }
        let Some(images) = files.iter().map(followup_image).collect::<Option<Vec<_>>>() else {
            return false;
        };
        if !peer_contract::delivery_receipt::FollowupImage::valid_message("", &images)
            || files
                .iter()
                .any(|file| self.files.iter().any(|prev| prev.id == file.id))
        {
            return false;
        }
        Arc::make_mut(&mut self.files).extend(files);
        self.changed();
        true
    }

    #[cfg(feature = "local-acceptance")]
    pub(crate) fn remove_image(&mut self, index: usize) {
        if self.mode == Mode::Worker && index < self.files.len() {
            Arc::make_mut(&mut self.files).remove(index);
            self.changed();
        }
    }

    pub(crate) fn mount(&mut self) -> u64 {
        static INSTANCE: AtomicU64 = AtomicU64::new(1);
        #[cfg(feature = "local-acceptance")]
        { self.observed = None; }
        self.instance = INSTANCE.fetch_add(1, Ordering::Relaxed);
        self.instance
    }

    pub(crate) fn reserve_worker(
        &mut self,
        instance: u64,
        target: &Target,
        snapshot: &RuntimeSnapshot,
        op: String,
        zh: bool,
    ) -> Option<Arc<WorkerInput>> {
        if self.instance != instance
            || self.mode != Mode::Worker
            || !self.expanded
            || self.pending
            || !self.op.is_empty()
            || self.empty()
            || op.is_empty()
            || self.originals.len() >= 2
            || !target.matches(snapshot)
        {
            return None;
        }
        let attachments: Vec<_> = self
            .files
            .iter()
            .map(crate::state::worker_queue::payload_to_queued_meta)
            .collect();
        if self.originals.iter().any(|o| {
            o.request.operation_id == op
                || (o.request.text == self.text && o.request.attachments == attachments)
        }) {
            return None;
        }
        let (target_kind, target_id, matter_id) = match &target.task {
            Some((mid, run)) => (
                WorkerDeliveryTargetKind::MatterRun,
                run.clone(),
                Some(mid.clone()),
            ),
            None => (
                WorkerDeliveryTargetKind::StandaloneWorker,
                target.session.clone(),
                None,
            ),
        };
        let origin = Origin::capture(snapshot, &target.workspace)?;
        let original = Arc::new(WorkerInput {
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            continuation: if let Some((mid, run)) = &target.task
                && snapshot
                    .matter_details
                    .get(mid)?
                    .runs
                    .iter()
                    .any(|r| r.run_id == *run && r.state == "settled")
            {
                Some(self.continuation(snapshot, target, mid, run, &origin, &op)?)
            } else {
                None
            },
            #[cfg(feature = "local-acceptance")]
            observed: self.observed.clone(),
            instance,
            revision: self.revision,
            files: self.files.clone(),
            origin,
            session: target.session.clone(),
            request: WorkerSendRequest {
                workspace_id: target.workspace.clone(),
                target_kind,
                target_id,
                matter_id,
                operation_id: op.clone(),
                text: self.text.clone(),
                intent: Some(WorkerDeliveryIntent::Followup),
                attachments,
                expected_epoch: Some(target.epoch),
                ack_unknown_risk: None,
                interrupt_current: None,
            },
        });
        self.originals.push(original.clone());
        self.op = op;
        self.pending = true;
        self.status = if zh {
            "正在提交…"
        } else {
            "Submitting…"
        }
        .into();
        Some(original)
    }

    pub(crate) fn worker_reply(
        &mut self,
        original: &Arc<WorkerInput>,
        reply: &WorkerReply,
        zh: bool,
    ) -> bool {
        #[cfg(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        ))]
        if let WorkerReply::Reserved(receipt) = reply
            && !original
                .continuation
                .as_ref()
                .is_some_and(|source| receipt.original == *source && receipt.matches(&source.key))
        {
            return false;
        }
        if reply.recorded() {
            if self.instance != original.instance
                || !self.originals.iter().any(|o| Arc::ptr_eq(o, original))
            {
                return false;
            }
            // A confirmed older original no longer occupies a pending slot.
            // It never owns an edit made after the press, even an edit-back.
            self.originals.retain(|o| !Arc::ptr_eq(o, original));
            if self.revision == original.revision
                && self.pending
                && self.op == original.request.operation_id
                && self.mode == Mode::Worker
                && self.text == original.request.text
                && Arc::ptr_eq(&self.files, &original.files)
            {
                self.text.clear();
                self.files = Arc::default();
                self.changed();
                self.status = reply.label(zh);
                return true;
            }
            return false;
        }
        if self.instance != original.instance
            || self.revision != original.revision
            || !self.pending
            || self.op != original.request.operation_id
            || self.mode != Mode::Worker
            || self.text != original.request.text
            || !Arc::ptr_eq(&self.files, &original.files)
            || !self.originals.iter().any(|o| Arc::ptr_eq(o, original))
        {
            return false;
        }
        self.pending = false;
        if !matches!(reply, WorkerReply::Unknown | WorkerReply::Queued(_)) {
            // Only the local write fence, with the entire original still in place.
            self.op.clear();
            self.originals.retain(|o| !Arc::ptr_eq(o, original));
        }
        self.status = reply.label(zh);
        false
    }
}

#[cfg(feature = "local-acceptance")]
fn followup_image(
    file: &crate::rpc::ComposerAttachmentPayload,
) -> Option<peer_contract::delivery_receipt::FollowupImage> {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    if file.kind != crate::rpc::AttachmentKind::Image
        || file.local_path.is_some()
        || file.blob_digest.is_some()
        || file.draft_blob_digest.is_some()
        || file.text.is_some()
    {
        return None;
    }
    let data_url = file.data_url.as_ref()?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_url.split_once(',')?.1)
        .ok()?;
    // Reject truncated clipboard containers before accepting any member.
    // This does not replace the receiver's full decode.
    let intact = match file.mime_type.as_str() {
        "image/png" => {
            bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
        }
        "image/webp" => {
            bytes.len() >= 12
                && bytes.starts_with(b"RIFF")
                && &bytes[8..12] == b"WEBP"
                && bytes[4..8] == ((bytes.len() - 8) as u32).to_le_bytes()
        }
        _ => false,
    };
    if !intact || Some(bytes.len() as u64) != file.size_bytes.0 {
        return None;
    }
    Some(peer_contract::delivery_receipt::FollowupImage {
        id: file.id.clone(),
        name: file.name.clone(),
        kind: "image".into(),
        source_kind: "user_upload".into(),
        mime_type: file.mime_type.clone(),
        size_bytes: bytes.len().try_into().ok()?,
        sha256: format!("{:x}", Sha256::digest(bytes)),
        data_url: data_url.clone(),
    })
}

#[cfg(test)]
mod tests;

impl RuntimeBridge {
    pub(crate) async fn set_worker_effort(
        &self,
        req: peer_contract::worker_delivery::SetWorkerEffortRequest,
    ) -> Result<peer_contract::worker_delivery::WorkerEffortView, String> {
        let (rpc, worker) = self.read_client.get().ok_or("worker_disconnected")?;
        let rpc = rpc.clone();
        worker
            .spawn(async move { rpc.set_worker_effort(&req).await })
            .await
            .map_err(|_| "worker_request_interrupted".to_owned())?
            .map_err(|err| err.to_string())
    }
}
