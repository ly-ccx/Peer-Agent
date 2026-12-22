//! Recovery is scoped to the mounted conversation. No prior attempt or file grant is replayed.
use crate::{
    rpc::{AttachmentKind, ComposerAttachmentPayload, ConversationMessage, ConversationRole},
    state::RuntimeBridge,
    ui::composer::attachments::{attachment_id, inline_key},
};
use nsh_core::prelude::*;
use std::{rc::Rc, sync::Arc};

#[derive(Clone)]
pub(crate) struct EngineSettings(pub Rc<dyn Fn()>);
#[derive(Clone)]
pub(super) struct Restore(pub Rc<dyn Fn(String)>, pub Signal<Option<String>>);

pub(super) fn stage(value: &str, zh: bool) -> &'static str {
    let (cn, en) = match value {
        "paused" => ("已暂停", "Paused"),
        "submit" => ("提交消息", "Submitting message"),
        "frozen" => ("核对模型与绑定", "Checking model & binding"),
        "queued" => ("排队调度", "Scheduling"),
        "tool" => ("工具执行", "Running tools"),
        "admission" => ("核对权限", "Checking access"),
        "selection" | "model_load" => ("加载模型", "Loading model"),
        "profile" | "config" => ("读取配置", "Reading settings"),
        "oauth" | "helper_lookup" | "helper_spawn" | "helper_get" => {
            ("核对凭据", "Checking credentials")
        }
        "verification" => ("核验结果", "Verifying results"),
        "timeline" => ("保存记录", "Saving history"),
        "lease_recovery" => ("恢复任务", "Recovering task"),
        "running" | "stream_response" | "codex_turn" | "acp_turn" | "claude_turn" => {
            ("生成回复", "Generating reply")
        }
        _ => ("阶段未记录", "Stage unavailable"),
    };
    if zh { cn } else { en }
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
                editor.focus();
            });
        }),
        notice,
    ));
}
