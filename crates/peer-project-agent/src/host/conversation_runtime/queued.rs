//! Materialise selected desktop inputs outside the scheduler writer. Re-read
//! from the original workspace both before enqueue and when claiming. A path,
//! a display preview, or the existence of a file under a digest never suffices.
use super::{Foreground, NativeProjectHost, ProjectError};
use crate::attachments;
use peer_contract::{
    conversation::{AttachmentKind, ComposerAttachmentPayload},
    delivery_receipt::{FOLDER_UNAVAILABLE, QUEUE_ATTACHMENT_UNAVAILABLE, QUEUE_QUOTE_UNAVAILABLE},
    worker_delivery::MainChatOriginal,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;

impl NativeProjectHost {
    /// An existing direct admission is not a fresh turn. A retry of the
    /// transport with the same operation must not reset the slot or wake it.
    pub fn read_desktop_duplicate(
        &self,
        workspace: &str,
        logical: &str,
        input_id: &str,
        text: &str,
        quotes: &[String],
        uploads: &[Value],
    ) -> Option<super::ProjectInput> {
        let (profile, _, _) = self.direct_scope(workspace, Some(logical)).ok()?;
        let fg = Foreground::open(self, &profile).ok()?;
        crate::verifier::delegated_access(self.data_home(), workspace).ok()?;
        self.input_principal(workspace, &fg.bot).ok()?;
        let message = fg
            .kernel
            .foreground_submission(workspace, &fg.bot, logical, input_id)
            .ok()??;
        let input: super::ProjectInput = serde_json::from_value(message).ok()?;
        if input.input_id != input_id
            || input.workspace_id != workspace
            || input.surface != "desktop"
            || !input.thread_target.is_main()
            || input.text != text
            || input.quote_refs != quotes
            || !input.anchor_refs.is_empty()
            || !input.task_refs.is_empty()
            || !input.attachment_refs.is_empty()
            || input.answer_to.is_some()
            || input.history_ref.is_some()
            || input.history_snapshot_id.is_some()
            || input.history_confirmed.is_some()
        {
            return None;
        }
        peer_store::matter::v11::delivery::DeliveryPayload::verify_uploads(
            input.attachments.as_deref().unwrap_or_default(),
            uploads,
            |item| attachments::original::verified_spill(self.data_home(), workspace, item),
        )
        .ok()?;
        Some(input)
    }

    pub fn prepare_desktop_original(
        &self,
        workspace: &str,
        logical: &str,
        original: &MainChatOriginal,
    ) -> Result<Vec<Value>, ProjectError> {
        if !original.valid() {
            return Err(ProjectError::code("INVALID_ATTACHMENT"));
        }
        if let Some(id) = original.quote_refs.first() {
            let (profile, _, _) = self.direct_scope(workspace, Some(logical))?;
            let mut fg = Foreground::open(self, &profile)?;
            let read = |fg: &Foreground| {
                fg.kernel
                    .pending_desktop_quote(workspace, &fg.bot, logical, fg.head.generation, id)
            };
            // The previous answer can be committed but not yet indexed.
            let quoted = read(&fg)
                .or_else(|_| {
                    let fence = fg.fence(self, workspace).map_err(|_| ())?;
                    fg.kernel
                        .prepare_handoff_history(fence, &fg.bot, logical, fg.head.generation, None)
                        .map_err(|_| ())?;
                    read(&fg).map_err(|_| ())
                })
                .map_err(|_| ProjectError::code(QUEUE_QUOTE_UNAVAILABLE))?;
            if !attachments::original::intact(self.data_home(), workspace, &quoted.attachments) {
                return Err(ProjectError::code(QUEUE_QUOTE_UNAVAILABLE));
            }
        }
        original
            .attachments
            .iter()
            .map(|part| {
                self.queued_upload(workspace, part).ok_or_else(|| {
                    ProjectError::code(if part.kind == AttachmentKind::Folder {
                        FOLDER_UNAVAILABLE
                    } else {
                        QUEUE_ATTACHMENT_UNAVAILABLE
                    })
                })
            })
            .collect()
    }

    fn queued_upload(&self, ws: &str, part: &ComposerAttachmentPayload) -> Option<Value> {
        let upload = if let Some(key) = &part.draft_blob_digest {
            self.drafts().read_blob_by_digest(ws, key).ok()?
        } else {
            attachments::normalize_user_upload(&serde_json::to_value(part).ok()?).ok()?
        };
        let size = part.size_bytes.0?;
        if upload["sourceKind"] != "user_upload"
            || upload["id"] != part.id
            || upload["name"] != part.name
            || upload["mimeType"] != part.mime_type
            || upload["size"] != size
            || upload["kind"] != serde_json::to_value(part.kind).ok()?
        {
            return None;
        }
        let key = part.blob_digest.as_deref();
        match part.kind {
            AttachmentKind::Folder => {
                if upload["blobDigest"] != key? {
                    return None;
                }
                attachments::folders::resolve(self.data_home(), ws, &upload).ok()?;
            }
            AttachmentKind::File => {
                if upload["blobDigest"] != key? {
                    return None;
                }
                let path = attachments::resolve_workspace_file_attachment_path(
                    self.data_home(),
                    ws,
                    &upload,
                )?;
                let file = std::fs::File::open(path).ok()?;
                let mut digest = Sha256::new();
                if file.metadata().ok()?.len() != size
                    || std::io::copy(&mut file.take(size.checked_add(1)?), &mut digest).ok()?
                        != size
                    || format!("{:x}", digest.finalize()) != key?
                {
                    return None;
                }
            }
            AttachmentKind::Text | AttachmentKind::Image => {
                let bytes = if part.kind == AttachmentKind::Text {
                    upload["text"].as_str()?.as_bytes().to_vec()
                } else {
                    attachments::read_verified_attachment_bytes(self.data_home(), ws, &upload)
                        .ok()?
                        .1
                };
                if bytes.len() as u64 != size
                    || key
                        .is_some_and(|expected| format!("{:x}", Sha256::digest(&bytes)) != expected)
                {
                    return None;
                }
            }
            AttachmentKind::Unsupported => return None,
        }
        Some(upload)
    }
}
