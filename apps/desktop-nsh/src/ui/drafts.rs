use crate::{
    rpc::{ComposerAttachmentPayload, GroupMentionSpan, QuoteReference, group::GroupImage},
    state::{
        RuntimeBridge,
        drafts::{Draft, Key},
    },
};
use nsh_core::prelude::*;
use std::sync::Arc;
pub(super) fn bot_key(bot: &crate::rpc::BotListItem, thread: &str) -> Key {
    let ws = &bot.workspace_id;
    if let Some(b) = use_context::<Arc<RuntimeBridge>>() {
        let cid = [bot.logical_conversation_id.as_str(), thread]
            .into_iter()
            .find(|id| !id.trim().is_empty() && !id.starts_with("bot:"))
            .map(str::to_owned);
        if let Ok(mut book) = b.drafts.lock() {
            return book.bot(ws, crate::state::reads::registration(bot), cid);
        }
    }
    Key::Bot(ws.clone(), bot.effective_conversation_id())
}

pub(super) struct Editor {
    pub text: Signal<String>,
    pub quote: Signal<Option<QuoteReference>>,
    pub files: Signal<Vec<ComposerAttachmentPayload>>,
    pub mentions: Signal<Vec<GroupMentionSpan>>,
    pub images: Signal<Vec<GroupImage>>,
}
pub(super) fn bind(key: Key, initial: Draft) -> Editor {
    let bridge = use_context::<Arc<RuntimeBridge>>();
    let mut owner = None;
    let d = bridge
        .as_ref()
        .and_then(|b| {
            let mut book = b.drafts.lock().ok()?;
            if matches!(key, Key::Bot(..)) {
                owner = Some(book.mount(&key));
            }
            book.read(&key)
        })
        .unwrap_or(initial);
    if let (Some(editor), Some(runtime)) = (owner.clone(), bridge.clone()) {
        provide_context(editor.clone());
        cleanup(move || {
            if let Ok(mut book) = runtime.drafts.lock() {
                book.unmount(&editor);
            }
        });
    }
    let text = signal(d.text);
    let quote = signal(d.quote);
    let files = signal(d.files);
    let mentions = signal(d.mentions);
    let images = signal(d.images);
    if let Some(b) = bridge {
        effect(move || {
            let value = Draft {
                text: text.get(),
                quote: quote.get(),
                files: files.get(),
                mentions: mentions.get(),
                images: images.get(),
            };
            if let Ok(mut book) = b.drafts.lock()
                && owner.as_ref().is_none_or(|editor| book.owns(editor))
            {
                book.save(key.clone(), value);
            }
        });
    }
    Editor {
        text,
        quote,
        files,
        mentions,
        images,
    }
}

/// Capture the source shown with this editor, never the layout snapshot from
/// before a provisional conversation received its first logical id.
#[derive(Clone)]
pub(super) struct Resident {
    pub bridge: Arc<RuntimeBridge>,
    editor: crate::state::drafts::Editor,
    fields: super::runtime_fields::RuntimeFields,
    pub workspace: String,
}

impl Resident {
    pub fn current(ws: &str) -> Option<Self> {
        Some(Self {
            bridge: use_context()?,
            editor: use_context()?,
            fields: use_context()?,
            workspace: ws.to_owned(),
        })
    }

    pub fn point(&self) -> Option<crate::state::drafts::EditPoint> {
        let source = self
            .fields
            .live
            .with_untracked(|s| s.capture_input_source(&self.workspace))?;
        self.bridge.edit_point(&self.editor, source)
    }
}
