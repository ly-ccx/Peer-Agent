//! Recovery is scoped to the mounted conversation. No prior attempt or file grant is replayed.
use crate::{
    rpc::{
        AttachmentKind, ComposerAttachmentPayload, ConversationCard, ConversationMessage,
        ConversationRole, DeliveryReceiptState,
    },
    state::RuntimeBridge,
    ui::composer::attachments::{attachment_id, inline_key},
};
use nsh_core::prelude::*;
use std::{rc::Rc, sync::Arc};

#[derive(Clone)]
pub(crate) struct EngineSettings(pub Rc<dyn Fn()>);
#[derive(Clone)]
pub(super) struct Restore(pub Rc<dyn Fn(String)>, pub Signal<Option<String>>);

/// Scoped actions for removing one or all failed messages in the current conversation (r45f Fix 16B).
#[derive(Clone)]
pub(super) struct FailedInputActions {
    pub remove: Rc<dyn Fn(String)>,
    pub clear_all: Rc<dyn Fn()>,
    pub failed_count: Memo<usize>,
}

fn count_failed_messages(rows: &crate::state::History<ConversationMessage>) -> usize {
    let mut user_failed_ids = std::collections::HashSet::new();
    let mut count = 0usize;
    for m in rows.iter() {
        let user_failed = m.role == ConversationRole::User
            && (m.delivery_state == DeliveryReceiptState::NeedsRecovery
                || m.cards
                    .iter()
                    .any(|c| matches!(c, ConversationCard::Failure(_))));
        if user_failed {
            count += 1;
            user_failed_ids.insert(m.id.as_str());
            if let Some(id) = m.input_id.as_deref() {
                user_failed_ids.insert(id);
            }
        }
    }
    for m in rows.iter() {
        if m.role == ConversationRole::Assistant
            && m.cards
                .iter()
                .any(|c| matches!(c, ConversationCard::Failure(_)))
            && !m
                .reply_to
                .iter()
                .any(|id| user_failed_ids.contains(id.as_str()))
        {
            count += 1;
        }
    }
    count
}

fn remove_from_local_signal(
    messages: Signal<crate::state::History<ConversationMessage>>,
    target_id: &str,
) {
    messages.update(|rows| {
        let mut targets = std::collections::HashSet::new();
        targets.insert(target_id.to_owned());
        for m in rows.iter() {
            if m.id == target_id || m.input_id.as_deref() == Some(target_id) {
                targets.insert(m.id.clone());
                if let Some(id) = &m.input_id {
                    targets.insert(id.clone());
                }
            }
        }
        rows.retain(|m| {
            if targets.contains(&m.id) || m.input_id.as_ref().is_some_and(|id| targets.contains(id))
            {
                return false;
            }
            if m.role == ConversationRole::Assistant
                && m.cards
                    .iter()
                    .any(|c| matches!(c, ConversationCard::Failure(_)))
                && !m.reply_to.is_empty()
                && m.reply_to.iter().all(|id| targets.contains(id))
            {
                return false;
            }
            true
        });
    });
}

pub(super) fn install(
    ws: String,
    messages: Signal<crate::state::History<ConversationMessage>>,
    draft: Signal<String>,
    attachments: Signal<Vec<ComposerAttachmentPayload>>,
    editor: ElementRef,
) {
    let bridge = use_context::<Arc<RuntimeBridge>>();
    let notice = signal(None);
    let pending = signal(false);
    let zh = use_context::<crate::ui::runtime_fields::RuntimeFields>()
        .is_none_or(|f| f.live.with_untracked(|s| s.locale.starts_with("zh")));

    let ws_rm = ws.clone();
    let bridge_rm = bridge.clone();
    let remove_one: Rc<dyn Fn(String)> = Rc::new(move |id: String| {
        if let Some(b) = &bridge_rm {
            b.remove_failed_input(&ws_rm, &id);
        }
        remove_from_local_signal(messages, &id);
    });

    let ws_clear = ws.clone();
    let bridge_clear = bridge.clone();
    let clear_all: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(b) = &bridge_clear {
            b.clear_all_failed_inputs(&ws_clear);
        }
        messages.update(|rows| {
            let mut targets = std::collections::HashSet::new();
            for m in rows.iter() {
                if m.role == ConversationRole::User
                    && (m.delivery_state == DeliveryReceiptState::NeedsRecovery
                        || m.cards
                            .iter()
                            .any(|c| matches!(c, ConversationCard::Failure(_))))
                {
                    targets.insert(m.id.clone());
                    if let Some(id) = &m.input_id {
                        targets.insert(id.clone());
                    }
                } else if m.role == ConversationRole::Assistant
                    && m.cards
                        .iter()
                        .any(|c| matches!(c, ConversationCard::Failure(_)))
                {
                    targets.insert(m.id.clone());
                    for r in &m.reply_to {
                        targets.insert(r.clone());
                    }
                }
            }
            rows.retain(|m| {
                !targets.contains(&m.id)
                    && m.input_id.as_ref().is_none_or(|id| !targets.contains(id))
            });
        });
    });

    let failed_count = computed(move || messages.with(count_failed_messages));
    provide_context(FailedInputActions {
        remove: Rc::clone(&remove_one),
        clear_all,
        failed_count,
    });

    let remove_after_restore = Rc::clone(&remove_one);
    provide_context(Restore(
        Rc::new(move |id| {
            if pending.get_untracked() {
                return;
            }
            let Some(input) = messages.with_untracked(|rows| {
                rows.iter()
                    .find(|m| {
                        m.role == ConversationRole::User
                            && (m.id == id || m.input_id.as_ref() == Some(&id))
                    })
                    .cloned()
            }) else {
                notice.set(Some(
                    if zh {
                        "请先加载原消息。"
                    } else {
                        "Load the original message first."
                    }
                    .into(),
                ));
                return;
            };
            let ws = ws.clone();
            let bridge = bridge.clone();
            let remove_cb = Rc::clone(&remove_after_restore);
            let target_id = id.clone();
            pending.set(true);
            notice.set(None);
            let _task = spawn(async move {
                let mut ready = Vec::new();
                let count = input.attachments.len();
                for mut a in input.attachments {
                    a.local_path = None;
                    if a.kind == AttachmentKind::Image {
                        if a.data_url.is_none()
                            && let Some(digest) = a.blob_digest.clone()
                            && let Some(b) = &bridge
                        {
                            a.data_url = b
                                .input_image(ws.clone(), Some(digest), None, a.mime_type.clone())
                                .await
                                .map(|(_, url)| url);
                        }
                        let Some(key) = a
                            .data_url
                            .as_deref()
                            .filter(|url| url.starts_with("data:image/"))
                            .and_then(inline_key)
                        else {
                            continue;
                        };
                        if a.blob_digest.as_ref().is_some_and(|d| *d != key) {
                            continue;
                        }
                        a.blob_digest = None;
                        a.text = None;
                    } else if a.kind == AttachmentKind::File {
                        if a.blob_digest.is_none() {
                            continue;
                        }
                        a.data_url = None;
                        a.text = None;
                    } else if a.kind != AttachmentKind::Text || a.text.is_none() {
                        continue;
                    }
                    a.id = attachment_id("restore");
                    ready.push(a);
                }
                if !pending.try_set(false) {
                    return;
                }
                if !draft.get_untracked().is_empty() || !attachments.with_untracked(Vec::is_empty) {
                    notice.set(Some(
                        if zh {
                            "请先保存或清空当前草稿。"
                        } else {
                            "Save or clear the current draft first."
                        }
                        .into(),
                    ));
                    return;
                }
                if ready.len() != count {
                    notice.set(Some(
                        if zh {
                            "部分附件不可用，请重新添加。"
                        } else {
                            "Reattach any missing files."
                        }
                        .into(),
                    ));
                }
                batch(|| {
                    draft.set(input.content);
                    attachments.set(ready);
                });
                // Remove the old failed message & failure card immediately so editing and
                // pressing Enter produces one clean message with zero duplicate stacking.
                remove_cb(target_id);
                editor.focus();
            });
        }),
        notice,
    ));
}
