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
    provide_context(DraftRegistration(bot.profile.registration_id.clone()));
    if let Some(b) = use_context::<Arc<RuntimeBridge>>() {
        let cid = [bot.logical_conversation_id.as_str(), thread]
            .into_iter()
            .find(|id| !id.trim().is_empty() && !id.starts_with("bot:"))
            .map(str::to_owned);
        if let Some(key) = b.layout_key(bot, cid) {
            return key;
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

    pub fn select_quote(&self, quote: &QuoteReference) -> bool {
        if let Some(point) = self.point() {
            return self.bridge.select_quote(point, quote);
        }
        self.fields
            .live
            .with_untracked(|s| self.bridge.stage_quote(&self.editor, s, quote))
    }

    pub fn has_quote(&self, quote: &QuoteReference) -> bool {
        if let Some(point) = self.point() {
            return self.bridge.selected_quote(&point, quote);
        }
        self.pending_quote(quote)
    }

    pub fn pending_quote(&self, quote: &QuoteReference) -> bool {
        self.fields
            .live
            .with(|s| self.bridge.pending_quote(&self.editor, s, quote))
    }

    pub fn point(&self) -> Option<crate::state::drafts::EditPoint> {
        let source = self
            .fields
            .live
            .with_untracked(|s| s.capture_input_source(&self.workspace))?;
        self.bridge.edit_point(&self.editor, source)
    }
}

/// The pinned or selected conversation may be outside the prefetched rows.
/// Recheck only a missing policy for this selection and identity. An unrelated
/// publication or a failed request does not start a retry loop.
pub(super) fn watch_access(
    live: Signal<crate::state::RuntimeSnapshot>,
    selection: Signal<Option<super::roster::RosterSelection>>,
    bridge: Arc<RuntimeBridge>,
) {
    let pending = computed(move || {
        live.with(|s| {
            if !s.ready || !s.connected || s.reconnecting {
                return None;
            }
            let ws = match selection.get() {
                Some(super::roster::RosterSelection::Bot(ws)) => ws,
                Some(super::roster::RosterSelection::Group(_)) => return None,
                None => crate::state::default_bot(&s.bots)?.workspace_id.clone(),
            };
            let mut matching = s.bots.iter().filter(|bot| bot.workspace_id == ws);
            let bot = matching.next()?;
            let registration = bot.profile.registration_id.as_deref()?;
            if matching.next().is_some()
                || registration.is_empty()
                || registration.trim() != registration
                || bot.history_unavailable()
                || (s.access_revisions.contains_key(&ws) && s.access_policies.contains_key(&ws))
            {
                return None;
            }
            Some((
                s.generation,
                s.edits.source,
                s.input_origins.get(&ws).copied(),
                registration.to_owned(),
                ws,
            ))
        })
    });
    effect(move || {
        if let Some((_, _, _, _, ws)) = pending.get() {
            bridge.send_worker_command(crate::state::AppCommand::ReadAccess(ws));
        }
    });
}

#[derive(Clone)]
struct DraftRegistration(Option<String>);

/// Keep the editor mounted, but remove its content and actions from the
/// visible tree as soon as its registered workspace loses access. Local
/// unregistered editors have no access to a registered draft key.
pub(super) fn visible(workspace: &str) -> Memo<bool> {
    let live = use_context::<super::runtime_fields::RuntimeFields>().map(|f| f.live);
    let ws = workspace.to_owned();
    let registration = use_context::<DraftRegistration>()
        .map(|v| v.0)
        .unwrap_or_else(|| {
            live.and_then(|l| {
                l.with_untracked(|s| {
                    s.bots
                        .iter()
                        .find(|b| b.workspace_id == ws)?
                        .profile
                        .registration_id
                        .clone()
                })
            })
        });
    computed(move || {
        live.is_none_or(|l| {
            l.with(|s| {
                let mut rows = s.bots.iter().filter(|b| b.workspace_id == ws);
                let Some(bot) = rows.next() else { return false };
                rows.next().is_none()
                    && !bot.history_unavailable()
                    && bot.profile.registration_id == registration
                    && (registration.is_none()
                        || crate::state::send_check::Origin::capture(s, &ws).is_some())
            })
        })
    })
}
