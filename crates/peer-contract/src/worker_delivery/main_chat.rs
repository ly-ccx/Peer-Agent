//! Lossless material for a negotiated desktop main-chat queue entry (ADR 175).
//! Quote excerpts are for display only. The host must resolve the quoted row
//! and the referenced originals in their own scope before delivery.
use super::{QueuedAttachmentMeta, QueuedMessageItem, WorkerDeliveryTargetKind};
use crate::conversation::{AttachmentKind, ComposerAttachmentPayload};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MainChatOriginal {
    pub quote_refs: Vec<String>,
    pub attachments: Vec<ComposerAttachmentPayload>,
}

// An old reader expecting an attachment needs id/name/kind, so it cannot
// interpret this as either an inline image or an empty list of attachments.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored<T> {
    main_chat_input_v1: T,
}

fn valid_part(file: &ComposerAttachmentPayload) -> bool {
    let digest = |d: &str| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit());
    let Some(size) = file.size_bytes.0 else {
        return false;
    };
    if file.id.trim().is_empty()
        || file.name.trim().is_empty()
        || file.mime_type.is_empty()
        || file.local_path.is_some()
    {
        return false;
    }
    let staged = match (&file.blob_digest, &file.draft_blob_digest) {
        (Some(key), Some(draft))
            if digest(key) && digest(draft) && file.data_url.is_none() && file.text.is_none() =>
        {
            true
        }
        (None, None) => false,
        _ => return false,
    };
    match file.kind {
        AttachmentKind::Image => {
            size > 0
                && file.mime_type.starts_with("image/")
                && (staged
                    || file.text.is_none()
                        && file.data_url.as_deref().is_some_and(|url| {
                            url.starts_with(&format!("data:{};base64,", file.mime_type))
                        }))
        }
        AttachmentKind::Text => {
            staged
                || file.data_url.is_none()
                    && file.text.as_ref().is_some_and(|s| s.len() as u64 == size)
        }
        AttachmentKind::File => staged,
        AttachmentKind::Folder => staged && size == 0 && file.mime_type == "inode/directory",
        AttachmentKind::Unsupported => false,
    }
}

impl MainChatOriginal {
    /// Shape only. This is never a substitute for host-side material verification.
    pub fn valid(&self) -> bool {
        let quote = match self.quote_refs.as_slice() {
            [] => false,
            [id, text] if !id.trim().is_empty() && id.len() <= 512 && !text.is_empty() => true,
            _ => return false,
        };
        let mut ids = HashSet::new();
        (quote
            || self
                .attachments
                .iter()
                .any(|f| f.draft_blob_digest.is_some() || f.kind != AttachmentKind::Image))
            && self.attachments.len() <= 100
            && self
                .attachments
                .iter()
                .all(|file| valid_part(file) && ids.insert(&file.id))
    }

    pub fn encode(&self) -> Option<String> {
        if !self.valid() {
            return None;
        }
        serde_json::to_string(&[Stored {
            main_chat_input_v1: self,
        }])
        .ok()
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let [stored]: [Stored<Self>; 1] = serde_json::from_str(raw).ok()?;
        let original = stored.main_chat_input_v1;
        // Includes exact fields of the normally lenient ComposerAttachmentPayload.
        (original.encode()?.as_str() == raw).then_some(original)
    }

    /// Display metadata only. Keep the sole original on the scoped receipt.
    pub fn previews(&self) -> Vec<QueuedAttachmentMeta> {
        self.attachments
            .iter()
            .map(|file| QueuedAttachmentMeta {
                id: file.id.clone(),
                name: file.name.clone(),
                kind: match file.kind {
                    AttachmentKind::Image => "image",
                    AttachmentKind::Text => "text",
                    AttachmentKind::File => "file",
                    AttachmentKind::Folder => "folder",
                    AttachmentKind::Unsupported => "unsupported",
                }
                .into(),
                mime_type: Some(file.mime_type.clone()),
                size_bytes: file.size_bytes.0,
                ..Default::default()
            })
            .collect()
    }

    pub fn matches(&self, row: &QueuedMessageItem) -> bool {
        row.target_kind == WorkerDeliveryTargetKind::MainChat
            && self.valid()
            && row.attachment_count as usize == self.attachments.len()
            && (!row.full_text.trim().is_empty() || !self.attachments.is_empty())
            && self.previews() == row.attachments
    }
}
