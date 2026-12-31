//! A scoped main input reaches this path only after a fresh enqueue reply.
//! V11 creates the delivery under input_id at version 1. Every edit, claim
//! and withdrawal changes that version. No proof can be inferred on remount.
use super::*;
use crate::state::worker_queue::{QueueTargetKey, WorkerQueueStore, queued_meta_to_payload};
use base64::Engine;
use peer_contract::worker_delivery::{QueuedAttachmentMeta, QueuedMessageItem};

pub(in crate::state::drafts) struct QueueVersion {
    revision: u64,
    seq: u64,
}

pub(crate) fn complete_image(file: &ComposerAttachmentPayload, part: &QueuedAttachmentMeta) -> bool {
    // Files and staged references have no durable byte source on the list
    // wire. Only a self-contained image can prove the entire original here.
    // Compare with the exact submitInput material, not a reconstructed
    // path. Extra blob references or text cannot round-trip on this wire.
    if file.kind != AttachmentKind::Image
        || file.data_url.is_none()
        || part.kind != "image"
        || part.path.is_some()
        || queued_meta_to_payload(part) != send_check::submit_attachment(file.clone())
    {
        return false;
    }
    let Some((prefix, payload)) = part.data_url.as_deref().and_then(|s| s.split_once(',')) else {
        return false;
    };
    if prefix != format!("data:{};base64", file.mime_type) || !file.mime_type.starts_with("image/")
    {
        return false;
    }
    base64::engine::general_purpose::STANDARD
        .decode(payload)
        .is_ok_and(|bytes| !bytes.is_empty() && part.size_bytes == Some(bytes.len() as u64))
}

fn original_row<'a>(
    state: &'a worker_queue::QueueTargetState,
    source: &ClickSource,
    draft: &Draft,
    revision: u64,
) -> Option<&'a QueuedMessageItem> {
    let binding = source.binding.as_ref()?;
    if !state.has_authoritative_projection()
        || state.state_revision != revision
        || !unique_files(&draft.files)
        || !draft.images.is_empty()
        || !draft.mentions.is_empty()
    {
        return None;
    }
    let mut matches = state
        .items
        .iter()
        .filter(|row| row.queue_id == binding.operation);
    let row = matches.next()?;
    (matches.next().is_none()
        && row.version == 1
        && row.seq > 0
        && row.status == "queued"
        && row.target_kind == peer_contract::worker_delivery::WorkerDeliveryTargetKind::MainChat
        && row.target_id == source.logical
        && row.full_text == draft.text
        && match &row.main_original {
            Some(original) => {
                original.matches(row)
                    && original.attachments.iter().cloned().eq(draft
                        .files
                        .iter()
                        .cloned()
                        .map(send_check::submit_attachment))
                    && send_check::original::same_quote(draft.quote.as_ref(), &original.quote_refs)
            }
            None => {
                draft.quote.is_none()
                    && row.attachment_count as usize == draft.files.len()
                    && row.attachments.len() == draft.files.len()
                    && draft
                        .files
                        .iter()
                        .zip(&row.attachments)
                        .all(|(file, part)| complete_image(file, part))
            }
        })
    .then_some(row)
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
impl RuntimeBridge {
    /// A confirmed withdrawal returns *the same* staged occurrences and quote
    /// to the owning empty editor. A later edit must invalidate this binding.
    pub(crate) fn adopt_tray_original(
        &self,
        editor: &Editor,
        source: &ClickSource,
        text: &str,
        original: &peer_contract::worker_delivery::MainChatOriginal,
    ) -> Option<Draft> {
        let snapshot = self.snapshot.lock().ok()?;
        if !source.matches(&snapshot, &source.origin.workspace) {
            return None;
        }
        self.drafts
            .lock()
            .ok()?
            .adopt_original(editor, source, text, original)
    }
}

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
impl Book {
    fn adopt_original(
        &mut self,
        editor: &Editor,
        source: &ClickSource,
        text: &str,
        original: &peer_contract::worker_delivery::MainChatOriginal,
    ) -> Option<Draft> {
        if !self.can_take_back(editor)
            || !self.target(editor, source)
            || !original.valid()
            || needs_staging(&original.attachments)
            || (text.trim().is_empty() && original.attachments.is_empty())
        {
            return None;
        }
        let quote = match original.quote_refs.as_slice() {
            [] => None,
            [id, excerpt] => Some(QuoteReference {
                message_id: id.clone(),
                sender_name: String::new(),
                excerpt: excerpt.clone(),
            }),
            _ => return None,
        };
        let draft = Draft {
            text: text.into(),
            quote,
            files: original.attachments.clone(),
            ..Default::default()
        };
        let key = &editor.key;
        self.save(key.clone(), draft.clone());
        if draft.quote.is_some() {
            self.quotes
                .insert(key.clone(), QuoteSelection::Bound(source.clone()));
        }
        for f in &draft.files {
            if f.draft_blob_digest.is_some() {
                self.managed
                    .entry(key.clone())
                    .or_default()
                    .insert(f.id.clone(), source.clone());
            }
        }
        Some(draft)
    }
}

impl QueueVersion {
    pub(super) fn current(
        &self,
        store: &WorkerQueueStore,
        source: &ClickSource,
        draft: &Draft,
    ) -> bool {
        let key = QueueTargetKey::main_chat(&source.origin.workspace, &source.logical);
        let state = store.get(&key);
        state.state_revision >= self.revision
            && original_row(&state, source, draft, state.state_revision)
                .is_some_and(|row| row.seq == self.seq)
    }
}

impl Book {
    pub(super) fn queued_receipt(
        &mut self,
        source: &ClickSource,
        id: &str,
        state: &worker_queue::QueueTargetState,
        revision: u64,
    ) -> bool {
        let Some(binding) = source.binding.as_ref() else {
            return false;
        };
        let Some(item) = self.submissions.get(id) else {
            return false;
        };
        if binding.operation != id
            || binding.editor.key != item.key
            || item.revision != binding.revision
            || item.refused
            || !self.owns(&binding.editor)
            || self.composing
            || !self.staging.is_empty()
            || self.rows.get(&item.key) != Some(&item.draft)
            || self.revisions.get(&item.key) != Some(&binding.revision)
            || !item
                .handoff
                .as_ref()
                .is_some_and(|h| h.phase == Phase::Retained && h.source == *source)
        {
            return false;
        }
        let Some(row) = original_row(state, source, &item.draft, revision) else {
            return false;
        };
        let seq = row.seq;
        if !self.finish(id, true, Some(source)) {
            return false;
        }
        if let Some(accepted) = self.accepted.get_mut(&binding.editor.key) {
            accepted.queue = Some(QueueVersion { revision, seq });
            return true;
        }
        false
    }
}

impl RuntimeBridge {
    pub(in crate::state) fn confirm_queue_custody(
        &self,
        rpc: &PeerRpcClient,
        source: &ClickSource,
        id: &str,
        revision: u64,
    ) {
        let ws = &source.origin.workspace;
        self.update_snapshot(|s| {
            if !send_check::admissible(self, rpc, s, source, ws, id) {
                return;
            }
            let key = QueueTargetKey::main_chat(ws, &source.logical);
            let state = self.worker_queues.get(&key);
            if self
                .drafts
                .lock()
                .is_ok_and(|mut book| book.queued_receipt(source, id, &state, revision))
            {
                s.draft_epoch = s.draft_epoch.wrapping_add(1);
            }
        });
    }
}

#[test]
fn locator_or_digest_cannot_substitute_for_inline_bytes() {
    use crate::state::worker_queue::payload_to_queued_meta;
    let mut file = ComposerAttachmentPayload {
        kind: AttachmentKind::Image,
        local_path: Some("/not-a-source/one.png".into()),
        id: "one".into(),
        name: "one.png".into(),
        mime_type: "image/png".into(),
        size_bytes: peer_contract::AttachmentByteSize(Some(1)),
        ..Default::default()
    };
    let mut part = payload_to_queued_meta(&file);
    part.path = None;
    part.data_url = Some("data:image/png;base64,AA==".into());
    assert!(!complete_image(&file, &part));
    file.data_url = part.data_url.clone();
    file.draft_blob_digest = Some("a".repeat(64));
    assert!(!complete_image(&file, &part));
    file.draft_blob_digest = None;
    part.path = file.local_path.clone();
    assert!(!complete_image(&file, &part));
    part.path = None;
    part.size_bytes = Some(2);
    assert!(!complete_image(&file, &part));
}
