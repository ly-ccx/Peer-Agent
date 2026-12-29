//! One mounted main editor, one conditional transfer to the existing command lane.
//! Always lock snapshot before Book. No renderer signals or I/O under either lock.
use super::*;
use send_check::ClickSource;

mod custody;
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub(crate) use custody::complete_image;
use custody::QueueVersion;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Editor {
    pub(super) key: Key,
    instance: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    editor: Editor,
    revision: u64,
    operation: String,
}

pub(super) struct Accepted {
    pub(super) draft: Draft,
    pub(super) revision: u64,
    pub(super) source: Option<ClickSource>,
    pub(super) queue: Option<QueueVersion>,
}

pub(super) struct Handoff {
    pub(super) source: ClickSource,
    phase: Phase,
}

#[derive(PartialEq, Eq)]
pub(in crate::state) enum Phase {
    Reserved,
    Submitted,
    Consuming,
    Retained,
}

impl Book {
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    pub(crate) fn can_take_back(&self, editor: &Editor) -> bool {
        self.owns(editor) && !self.composing && self.staging.is_empty() && !self.occupied(&editor.key)
    }

    pub(crate) fn mount(&mut self, key: &Key) -> Editor {
        self.sequence += 1;
        self.revisions.entry(key.clone()).or_default();
        let editor = Editor {
            key: key.clone(),
            instance: self.sequence,
        };
        self.active = Some(editor.clone());
        self.composing = false;
        self.staging.clear();
        editor
    }

    pub(crate) fn unmount(&mut self, editor: &Editor) {
        if self.owns(editor) {
            self.active = None;
            self.staging.clear();
        }
    }

    pub(crate) fn owns(&self, editor: &Editor) -> bool {
        self.active.as_ref() == Some(editor)
    }

    fn target(&mut self, editor: &Editor, source: &ClickSource) -> bool {
        self.owns(editor)
            && self.bot(
                &source.origin.workspace,
                &source.origin.registration,
                Some(source.logical.clone()),
            ) == editor.key
    }

    pub(crate) fn change(&mut self, editor: &Editor) {
        if self.owns(editor) {
            self.edited(&editor.key);
        }
    }

    pub(crate) fn composition(&mut self, editor: &Editor, composing: bool) {
        if self.owns(editor) {
            if composing {
                self.edited(&editor.key);
            }
            self.composing = composing;
        }
    }

    fn reserve(&mut self, point: EditPoint, id: &str, draft: Draft) -> Option<ClickSource> {
        let EditPoint {
            editor,
            revision,
            mut source,
        } = point;
        if self.composing
            || self.revisions.get(&editor.key) != Some(&revision)
            || !self.target(&editor, &source)
            || self.rows.get(&editor.key) != Some(&draft)
            || !self.staging.is_empty()
            || !unique_files(&draft.files)
            || needs_staging(&draft.files)
            || (draft.quote.is_some() && self.quotes.get(&editor.key) != Some(&source))
            || draft.files.iter().any(|file| {
                (file.kind == AttachmentKind::File
                    || (file.kind == AttachmentKind::Image && file.data_url.is_none()))
                    && self
                        .managed
                        .get(&editor.key)
                        .and_then(|ids| ids.get(&file.id))
                        != Some(&source)
            })
            || (draft.text.trim().is_empty() && draft.files.is_empty())
            || id.is_empty()
            || self.has_binding(id)
            || self.blocked(&editor.key, &draft)
        {
            return None;
        }
        source.binding = Some(Binding {
            editor: editor.clone(),
            revision,
            operation: id.to_owned(),
        });
        self.submissions.insert(
            id.into(),
            Submission {
                key: editor.key,
                draft,
                revision,
                refused: false,
                handoff: Some(Handoff {
                    source: source.clone(),
                    phase: Phase::Reserved,
                }),
            },
        );
        Some(source)
    }

    fn has_binding(&self, id: &str) -> bool {
        self.submissions.contains_key(id)
            || self.accepted.values().any(|a| {
                a.source
                    .as_ref()
                    .and_then(|s| s.binding.as_ref())
                    .is_some_and(|b| b.operation == id)
            })
    }

    // Historical local backpressure retries have no editor. They cannot consume
    // an active Book operation even if their message happens to carry its id.
    pub(in crate::state) fn transfer(&mut self, command: &AppCommand, consume: bool) -> bool {
        let AppCommand::SendBotMessage {
            source,
            workspace_id,
            input_id,
            text,
            quote,
            attachments,
            runtime_override,
        } = command
        else {
            return false;
        };
        let Some(source) = source.as_ref().filter(|s| s.binding.is_some()) else {
            return !self.has_binding(input_id);
        };
        let Some(item) = self.submissions.get_mut(input_id) else {
            return false;
        };
        let Some(h) = &mut item.handoff else {
            return false;
        };
        let (from, to) = if consume {
            (Phase::Submitted, Phase::Consuming)
        } else {
            (Phase::Reserved, Phase::Submitted)
        };
        if item.refused
            || h.source != *source
            || h.phase != from
            || source.origin.workspace != *workspace_id
            || runtime_override.is_some()
            || item.draft.text != *text
            || item.draft.quote != *quote
            || item.draft.files != *attachments
        {
            return false;
        }
        h.phase = to;
        true
    }

    pub(in crate::state) fn withheld(
        &mut self,
        ws: &str,
        id: &str,
        source: Option<&ClickSource>,
        expected: Phase,
    ) -> bool {
        if !self.awaiting_bot(ws, id) {
            return source.is_none_or(|s| s.binding.is_none());
        }
        let item = &self.submissions[id];
        if let Some(h) = &item.handoff
            && (source != Some(&h.source) || h.source.origin.workspace != ws || h.phase != expected)
        {
            return false;
        }
        self.finish(id, false, source.filter(|s| s.binding.is_some()));
        true
    }

    pub(in crate::state) fn receipt(
        &mut self,
        source: &ClickSource,
        id: &str,
        received: Option<&[ComposerAttachmentPayload]>,
    ) -> Option<bool> {
        if source.binding.is_none() {
            return (!self.has_binding(id)).then_some(false);
        }
        let item = self.submissions.get_mut(id)?;
        let h = item.handoff.as_mut()?;
        if item.refused || h.source != *source || h.phase != Phase::Consuming {
            return None;
        }
        if item.draft.quote.is_some() || !item.draft.mentions.is_empty() || !item.draft.images.is_empty()
            || !received.is_some_and(|parts| {
                parts.len() == item.draft.files.len() && item.draft.files.iter().zip(parts)
                    .all(|(draft, sent)| send_check::submit_attachment(draft.clone()) == *sent)
            }) {
            // A queue entry, preview or partial read cannot take custody.
            h.phase = Phase::Retained;
            return Some(false);
        }
        let mounted = source
            .binding
            .as_ref()
            .is_some_and(|b| self.owns(&b.editor));
        // The original revision is still protected after a remount, even
        // though the old editor no longer has a right to clear its successor.
        Some(self.finish(id, true, Some(source)) && mounted)
    }

    fn clear(&mut self, editor: &Editor, draft: &Draft, source: &ClickSource) -> bool {
        let Some(receipt) = self.accepted.get(&editor.key) else {
            return false;
        };
        if self.composing
            || !self.owns(editor)
            || receipt.source.as_ref() != Some(source)
            || !source
                .binding
                .as_ref()
                .is_some_and(|b| b.editor == *editor && b.revision == receipt.revision)
            || self.revisions.get(&editor.key) != Some(&receipt.revision)
            || &receipt.draft != draft
            || self.rows.get(&editor.key) != Some(draft)
        {
            return false;
        }
        self.save(editor.key.clone(), Draft::default());
        true
    }
}

impl RuntimeBridge {
    // A late layout can look up an existing key, but cannot decide which
    // logical conversation inherits the provisional editor.
    pub(crate) fn layout_key(&self, bot: &BotListItem, cid: Option<String>) -> Option<Key> {
        let ws = &bot.workspace_id;
        let Some(registration) = bot
            .profile
            .registration_id
            .as_deref()
            .filter(|r| !r.is_empty())
        else {
            // A local preview has no registration. Never alias the registered
            // key, even when its id happens to be the effective bot id.
            return Some(Key::Bot(
                ws.clone(),
                format!("local:{:?}", (bot.effective_bot_id(), cid)),
            ));
        };
        let s = self.snapshot.lock().ok()?;
        let mut book = self.drafts.lock().ok()?;
        // A known layout can be mounted while the reader is connecting.
        // edit_point and reserve still require a current origin and policy.
        let mut bots = s.bots.iter().filter(|b| b.workspace_id == *ws);
        if bots.next().is_some_and(|b| {
            b.profile.registration_id == bot.profile.registration_id
                && b.effective_bot_id() == bot.effective_bot_id()
        }) && bots.next().is_none()
            && cid == s.main_runtime_conversation_id(ws)
        {
            return Some(book.bot(ws, registration, cid));
        }
        let bound = book
            .bots
            .get(&(ws.clone(), registration.to_owned()))
            .and_then(Option::as_ref);
        Some(Book::conversation_key(ws, registration, cid, bound))
    }

    pub(crate) fn submit_editor(&self, point: EditPoint, id: String, draft: Draft) -> bool {
        let workspace_id = point.source.origin.workspace.clone();
        let source = {
            let Ok(s) = self.snapshot.lock() else {
                return false;
            };
            if !point.source.matches(&s, &workspace_id)
                || s.send_checks.contains_key(&id)
                || send_check::identity(&s, &workspace_id, &id).is_none()
                || s.conversations.get(&workspace_id).is_some_and(|c| {
                    c.messages
                        .iter()
                        .any(|m| m.id == id || m.input_id.as_ref() == Some(&id))
                })
            {
                return false;
            }
            let Ok(mut book) = self.drafts.lock() else {
                return false;
            };
            let Some(bound) = book.reserve(point, &id, draft.clone()) else {
                return false;
            };
            bound
        };
        self.send_worker_command(AppCommand::SendBotMessage {
            source: Some(source),
            workspace_id,
            input_id: id,
            text: draft.text,
            quote: draft.quote,
            attachments: draft.files,
            runtime_override: None,
        });
        true
    }

    pub(crate) fn clear_editor(&self, editor: &Editor, draft: &Draft) -> bool {
        let Ok(s) = self.snapshot.lock() else {
            return false;
        };
        let Ok(mut book) = self.drafts.lock() else {
            return false;
        };
        let Some(source) = book
            .accepted
            .get(&editor.key)
            .and_then(|a| a.source.clone())
        else {
            return false;
        };
        if !source.matches(&s, &source.origin.workspace)
            || !self
                .read_client
                .get()
                .is_some_and(|(rpc, _)| source.origin.current(&s, rpc))
            || source
                .binding
                .as_ref()
                .is_none_or(|b| s.send_checks.contains_key(&b.operation))
        {
            return false;
        }
        if let Some(version) = book.accepted[&editor.key].queue.as_ref()
            && (!self.read_client.get().is_some_and(|(rpc, _)| rpc.supports_scoped_input())
                || !version.current(&self.worker_queues, &source, draft))
        {
            return false;
        }
        book.clear(editor, draft, &source)
    }
}

#[derive(Clone)]
pub(crate) struct EditPoint {
    editor: Editor,
    revision: u64,
    source: ClickSource,
}

pub(crate) struct Stage {
    point: EditPoint,
    occurrence: u64,
    slot: usize,
    original: ComposerAttachmentPayload,
}

impl Book {
    fn point(&mut self, editor: &Editor, source: ClickSource) -> Option<EditPoint> {
        if !self.target(editor, &source) {
            return None;
        }
        Some(EditPoint {
            editor: editor.clone(),
            revision: *self.revisions.get(&editor.key)?,
            source,
        })
    }

    fn stage(
        &mut self,
        point: EditPoint,
        slot: usize,
        original: &ComposerAttachmentPayload,
    ) -> Option<Stage> {
        if !self.owns(&point.editor)
            || self.revisions.get(&point.editor.key) != Some(&point.revision)
            || self.rows.get(&point.editor.key)?.files.get(slot) != Some(original)
        {
            return None;
        }
        self.sequence += 1;
        let occurrence = self.sequence;
        self.staging.insert(original.id.clone(), occurrence);
        Some(Stage {
            point,
            occurrence,
            slot,
            original: original.clone(),
        })
    }

    fn pending(&self, stage: &Stage) -> bool {
        let editor = &stage.point.editor;
        self.owns(editor)
            && self.staging.get(&stage.original.id) == Some(&stage.occurrence)
            && self.rows.get(&editor.key).is_some_and(|d| {
                d.files.get(stage.slot) == Some(&stage.original)
                    && d.files.iter().filter(|f| f.id == stage.original.id).count() == 1
            })
    }

    fn staged(
        &mut self,
        stage: &Stage,
        files: &[ComposerAttachmentPayload],
        value: &ComposerAttachmentPayload,
    ) -> bool {
        let key = &stage.point.editor.key;
        if !self.pending(stage)
            || self.rows.get(key).is_none_or(|d| d.files != files)
            || value.id != stage.original.id
            || value.kind != stage.original.kind
            || value.name != stage.original.name
            || value.mime_type != stage.original.mime_type
            || value.size_bytes != stage.original.size_bytes
            || value.text != stage.original.text
            || value.data_url != stage.original.data_url
            || stage.original.blob_digest.is_some()
            || !matches!(value.kind, AttachmentKind::Image | AttachmentKind::File)
            || value.local_path.is_some()
            || !digest(value.draft_blob_digest.as_deref())
            || !available(value)
        {
            return false;
        }
        // Text and quote may have advanced independently since the selection.
        self.staging.remove(&stage.original.id);
        self.managed
            .entry(key.clone())
            .or_default()
            .insert(value.id.clone(), stage.point.source.clone());
        self.rows.get_mut(key).expect("checked row").files[stage.slot] = value.clone();
        self.edited(key);
        true
    }
}

fn digest(value: Option<&str>) -> bool {
    value.is_some_and(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
}

// A canonical upload JSON digest alone does not identify file bytes.
pub(super) fn available(file: &ComposerAttachmentPayload) -> bool {
    match file.kind {
        AttachmentKind::Image => {
            file.data_url
                .as_deref()
                .is_some_and(|s| s.starts_with("data:image/"))
                || (digest(file.blob_digest.as_deref())
                    && digest(file.draft_blob_digest.as_deref()))
        }
        AttachmentKind::Text => file.text.is_some(),
        AttachmentKind::File => digest(file.blob_digest.as_deref()),
        _ => false,
    }
}

impl RuntimeBridge {
    pub(crate) fn edit_point(&self, editor: &Editor, source: ClickSource) -> Option<EditPoint> {
        let s = self.snapshot.lock().ok()?;
        if !source.matches(&s, &source.origin.workspace) {
            return None;
        }
        self.drafts.lock().ok()?.point(editor, source)
    }

    /// Claim an empty, unchanged main editor before publishing the editable
    /// follow-up. No attachment, submission or tool grant is copied.
    pub(crate) fn prepare_follow_up(
        &self,
        point: EditPoint,
        click: &RecordedFollowUp,
        sender: &str,
        text: &str,
    ) -> Option<QuoteReference> {
        let snapshot = self.snapshot.lock().ok()?;
        let quote = click.quote(&snapshot, &point.source, sender)?;
        let mut book = self.drafts.lock().ok()?;
        let key = &point.editor.key;
        if !book.target(&point.editor, &point.source)
            || book.revisions.get(key) != Some(&point.revision)
            || book.composing
            || book.occupied(key)
            || !book.staging.is_empty()
        {
            return None;
        }
        book.save(
            key.clone(),
            Draft {
                text: text.to_owned(),
                quote: Some(quote.clone()),
                ..Default::default()
            },
        );
        book.quotes.insert(key.clone(), point.source);
        Some(quote)
    }

    pub(crate) fn select_quote(&self, point: EditPoint, quote: &QuoteReference) -> bool {
        let Ok(s) = self.snapshot.lock() else {
            return false;
        };
        let Ok(mut book) = self.drafts.lock() else {
            return false;
        };
        let key = &point.editor.key;
        if !point.source.matches(&s, &point.source.origin.workspace)
            || !book.owns(&point.editor)
            || book.revisions.get(key) != Some(&point.revision)
            || quote.message_id.trim().is_empty()
        {
            return false;
        }
        let mut row = book.read(key).unwrap_or_default();
        if row.quote.as_ref() == Some(quote) {
            book.edited(key);
        } else {
            row.quote = Some(quote.clone());
            book.save(key.clone(), row);
        }
        book.quotes.insert(key.clone(), point.source);
        true
    }

    pub(crate) fn selected_quote(&self, point: &EditPoint, quote: &QuoteReference) -> bool {
        let Ok(s) = self.snapshot.lock() else {
            return false;
        };
        let key = &point.editor.key;
        point.source.matches(&s, &point.source.origin.workspace)
            && self.drafts.lock().is_ok_and(|book| {
                book.owns(&point.editor)
                    && book.quotes.get(key) == Some(&point.source)
                    && book.rows.get(key).and_then(|row| row.quote.as_ref()) == Some(quote)
            })
    }

    pub(crate) fn selected_image(
        &self,
        point: &EditPoint,
        file: &ComposerAttachmentPayload,
    ) -> bool {
        let Ok(s) = self.snapshot.lock() else {
            return false;
        };
        point.source.matches(&s, &point.source.origin.workspace)
            && self.drafts.lock().is_ok_and(|book| {
                book.owns(&point.editor)
                    && book
                        .rows
                        .get(&point.editor.key)
                        .is_some_and(|row| row.files.contains(file))
            })
    }

    pub(crate) fn unchanged(&self, point: &EditPoint, empty: bool) -> bool {
        let Ok(s) = self.snapshot.lock() else {
            return false;
        };
        let Ok(book) = self.drafts.lock() else {
            return false;
        };
        point.source.matches(&s, &point.source.origin.workspace)
            && book.owns(&point.editor)
            && book.revisions.get(&point.editor.key) == Some(&point.revision)
            && (!empty
                || (!book.composing
                    && !book.occupied(&point.editor.key)
                    && book.staging.is_empty()))
    }

    // Signal effects may not have run yet. Commit only this append, under
    // the original editor version, before issuing any path request.
    pub(crate) fn append_files(
        &self,
        mut point: EditPoint,
        before: &[ComposerAttachmentPayload],
        added: &[ComposerAttachmentPayload],
    ) -> Option<Vec<Option<Stage>>> {
        let s = self.snapshot.lock().ok()?;
        if !point.source.matches(&s, &point.source.origin.workspace) {
            return None;
        }
        let mut book = self.drafts.lock().ok()?;
        let key = &point.editor.key;
        let mut row = book.read(key).unwrap_or_default();
        if !book.owns(&point.editor)
            || book.revisions.get(key) != Some(&point.revision)
            || row.files != before
        {
            return None;
        }
        row.files.extend_from_slice(added);
        book.save(key.clone(), row);
        point.revision = *book.revisions.get(key)?;
        Some(
            added
                .iter()
                .enumerate()
                .map(|(offset, file)| {
                    if file.kind == AttachmentKind::Folder
                        || file.local_path.is_none()
                        || file.blob_digest.is_some()
                    {
                        return None;
                    }
                    book.stage(point.clone(), before.len() + offset, file)
                })
                .collect(),
        )
    }

    pub(crate) fn stage_current(&self, stage: &Stage) -> bool {
        self.snapshot.lock().is_ok_and(|s| {
            let src = &stage.point.source;
            src.matches(&s, &src.origin.workspace)
                && self
                    .read_client
                    .get()
                    .is_some_and(|(rpc, _)| src.origin.current(&s, rpc))
                && self.drafts.lock().is_ok_and(|book| book.pending(stage))
        })
    }

    // A file URL from Finder normally stays managed. Only the isolated host
    // may turn a small staged PNG into the same complete input as a paste.
    // Read it from Core by digest, never by reopening the selected path.
    #[cfg(feature = "local-selftest")]
    pub(crate) async fn sample_upload(
        &self,
        stage: &Stage,
        file: &ComposerAttachmentPayload,
    ) -> Option<ComposerAttachmentPayload> {
        use base64::Engine;
        use sha2::{Digest, Sha256};
        if file.kind != AttachmentKind::Image
            || file.mime_type != "image/png"
            || !matches!(file.size_bytes.0, Some(1..=32768))
            || file.local_path.is_some()
            || file.data_url.is_some()
            || file.text.is_some()
            || !digest(file.blob_digest.as_deref())
            || !digest(file.draft_blob_digest.as_deref())
            || !self.stage_current(stage)
        {
            return None;
        }
        let ws = stage.point.source.origin.workspace.clone();
        let (_, url) = self
            .input_image(ws, file.blob_digest.clone(), None, file.mime_type.clone())
            .await?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(url.strip_prefix("data:image/png;base64,")?)
            .ok()?;
        if Some(bytes.len() as u64) != file.size_bytes.0
            || &format!("{:x}", Sha256::digest(&bytes)) != file.blob_digest.as_ref()?
        {
            return None;
        }
        Some(ComposerAttachmentPayload {
            data_url: Some(url),
            blob_digest: None,
            draft_blob_digest: None,
            ..file.clone()
        })
    }

    pub(crate) fn finish_stage(
        &self,
        stage: &Stage,
        files: &[ComposerAttachmentPayload],
        staged: &ComposerAttachmentPayload,
    ) -> bool {
        self.snapshot.lock().is_ok_and(|s| {
            let src = &stage.point.source;
            src.matches(&s, &src.origin.workspace)
                && self
                    .read_client
                    .get()
                    .is_some_and(|(rpc, _)| src.origin.current(&s, rpc))
                && self
                    .drafts
                    .lock()
                    .is_ok_and(|mut book| book.staged(stage, files, staged))
        })
    }
}

#[cfg(test)]
mod tests;
