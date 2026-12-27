use crate::{
    rpc::{ComposerAttachmentPayload, GroupMentionSpan, QuoteReference, group::GroupImage},
    state::{
        RuntimeBridge,
        drafts::{Draft, Key},
    },
};
use nsh_core::prelude::*;
use std::sync::Arc;
pub(super) fn bot_key(bot: &crate::rpc::BotListItem) -> Key {
    let ws = &bot.workspace_id;
    if let Some(b) = use_context::<Arc<RuntimeBridge>>() {
        let cid = b.snapshot().main_runtime_conversation_id(ws);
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
    let d = bridge
        .as_ref()
        .and_then(|b| {
            let mut book = b.drafts.lock().ok()?;
            if matches!(key, Key::Bot(..)) {
                book.edited(&key);
            }
            book.read(&key)
        })
        .unwrap_or(initial);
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
            if let Ok(mut book) = b.drafts.lock() {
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
