//! Verify what Core persisted for the exact direct submission, independently
//! of the optimistic row. A promoted image must still be retrievable in full.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

// The sender label is presentation only. The two submitted wire fields must
// agree at both edges: immutable Core row and exact editor revision.
pub(in crate::state) fn same_quote(quote: Option<&QuoteReference>, refs: &[String]) -> bool {
    match (quote, refs) {
        (None, []) => true,
        (Some(q), [id, excerpt]) => {
            !id.trim().is_empty()
                && !excerpt.is_empty()
                && &q.message_id == id
                && &q.excerpt == excerpt
        }
        _ => false,
    }
}

pub(super) fn matching_files<'a>(
    page: &'a ReadConversationResponse,
    logical: &str,
    input: &str,
    text: &str,
    refs: &[String],
) -> Option<&'a [ComposerAttachmentPayload]> {
    if !page.ok
        || logical.is_empty()
        || input.is_empty()
        || page.logical_conversation_id.as_deref() != Some(logical)
    {
        return None;
    }
    let mut rows = page.messages.iter().filter(|m| {
        m.role == ConversationRole::User && (m.input_id.as_deref() == Some(input) || m.id == input)
    });
    let row = rows.next()?;
    (row.input_id.as_deref() == Some(input)
        && row.content == text
        && !row.incomplete_quote
        && same_quote(row.quote.as_ref(), refs)
        && rows.next().is_none())
    .then_some(&row.attachments)
}

fn bytes(url: &str, file: &ComposerAttachmentPayload) -> Option<Vec<u8>> {
    let payload = url.strip_prefix(&format!("data:{};base64,", file.mime_type))?;
    let raw = STANDARD.decode(payload).ok()?;
    (!raw.is_empty() && Some(raw.len() as u64) == file.size_bytes.0).then_some(raw)
}

fn digest_of(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub(in crate::state) async fn verified<F: std::future::Future<Output = Option<String>> + Send>(
    page: &ReadConversationResponse,
    logical: &str,
    input: &SubmitInputRequest,
    read_image: impl Fn(String, String) -> F + Send,
) -> bool {
    let Some(parts) = matching_files(
        page,
        logical,
        &input.input_id,
        &input.text,
        &input.quote_refs,
    ) else {
        return false;
    };
    if parts.len() != input.attachments.len() || !drafts::unique_files(&input.attachments) {
        return false;
    }
    for (sent, saved) in input.attachments.iter().zip(parts) {
        // An opaque directory receipt represents a selected root, not a
        // retrievable image blob. Bind every field to the stored occurrence.
        if sent.draft_blob_digest.is_some() && sent.kind != AttachmentKind::Image {
            if drafts::needs_staging(std::slice::from_ref(sent))
                || sent.local_path.is_some()
                || sent.text.is_some()
                || sent.data_url.is_some()
                || saved.draft_blob_digest.is_some()
            {
                return false;
            }
            let mut expected = sent.clone();
            expected.draft_blob_digest = None;
            if sent.kind == AttachmentKind::Text {
                let Some(body) = saved.text.as_deref() else {
                    return false;
                };
                if expected.size_bytes.0 != Some(body.len() as u64)
                    || expected.blob_digest.take() != Some(digest_of(body.as_bytes()))
                {
                    return false;
                }
                expected.text = Some(body.into());
            }
            if &expected != saved {
                return false;
            }
            continue;
        }
        if sent.kind == AttachmentKind::Text
            && sent == saved
            && sent.local_path.is_none()
            && sent.data_url.is_none()
            && sent.blob_digest.is_none()
            && sent.draft_blob_digest.is_none()
            && sent
                .text
                .as_ref()
                .is_some_and(|text| sent.size_bytes.0 == Some(text.len() as u64))
        {
            continue;
        }
        if sent.kind != AttachmentKind::Image
            || saved.kind != AttachmentKind::Image
            || !sent.mime_type.starts_with("image/")
            || sent.mime_type != saved.mime_type
            || sent.id != saved.id
            || sent.name != saved.name
            || sent.size_bytes != saved.size_bytes
            || sent.local_path.is_some()
            || saved.local_path.is_some()
            || sent.text.is_some()
            || saved.text.is_some()
            || saved.draft_blob_digest.is_some()
        {
            return false;
        }
        // Only Core's immutable workspace blob, never a file path from history.
        let material = match (&saved.data_url, &saved.blob_digest) {
            (Some(url), None) => bytes(url, saved),
            (None, Some(key)) if key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) => {
                let Some(url) = read_image(key.clone(), saved.mime_type.clone()).await else {
                    return false;
                };
                bytes(&url, saved).filter(|raw| digest_of(raw) == *key)
            }
            _ => None,
        };
        let Some(raw) = material else { return false };
        let same = match (&sent.data_url, &sent.blob_digest, &sent.draft_blob_digest) {
            (Some(url), None, None) => bytes(url, sent).is_some_and(|original| original == raw),
            (None, Some(key), Some(_)) => {
                saved.blob_digest.as_ref() == Some(key) && digest_of(&raw) == *key
            }
            _ => false,
        };
        if !same {
            return false;
        }
    }
    true
}

/// Acknowledgement can precede the user row reaching the history window.
/// Re-read only a missing row in the same healthy window. A different row,
/// missing image or read error cannot be upgraded by a later observation.
pub(super) async fn readback(
    rpc: &PeerRpcClient,
    ws: &str,
    logical: &str,
    input: &SubmitInputRequest,
    current: impl Fn() -> bool + Sync,
) -> bool {
    let mut request = conversation_request(ws, None);
    request.conversation_id = Some(logical.into());
    use peer_contract::registry::{PROJECT_BOT_CONVERSATION_CHANGED, PROJECT_BOT_PROJECTION_DELTA};
    use peer_core_rpc::LocalCoreEvent;
    // Subscribe before the first read, so a concurrent commit cannot be missed.
    // An invalidation only wakes a read. It cannot establish a receipt.
    let mut events = rpc.subscribe_events();
    for attempt in 0..4 {
        if attempt != 0 {
            loop {
                let Ok(LocalCoreEvent::Notification { method, params }) = events.recv().await
                else {
                    return false;
                };
                if !current() {
                    return false;
                }
                let target = match method.as_str() {
                    PROJECT_BOT_CONVERSATION_CHANGED => &params["conversationId"],
                    PROJECT_BOT_PROJECTION_DELTA => &params["logicalConversationId"],
                    _ => continue,
                };
                if params["workspaceId"] == ws && target == logical {
                    break;
                }
            }
        }
        if !current() {
            return false;
        }
        let Ok(page) = rpc.read_conversation(&request).await else {
            return false;
        };
        if !page.ok || page.logical_conversation_id.as_deref() != Some(logical) || !current() {
            return false;
        }
        if page
            .messages
            .iter()
            .any(|m| m.id == input.input_id || m.input_id.as_deref() == Some(&input.input_id))
        {
            let valid = &current;
            return verified(&page, logical, input, |digest, mime| async move {
                if !valid() {
                    return None;
                }
                rpc.read_input_image(ws, &digest, &mime).await
            })
            .await;
        }
    }
    false
}

#[tokio::test]
async fn selected_folders_confirm_only_the_ordered_original_without_fetching_a_file() {
    let pick = |id: &str, d: &str| ComposerAttachmentPayload {
        id: id.into(),
        kind: AttachmentKind::Folder,
        mime_type: "inode/directory".into(),
        name: "actorcore".into(),
        size_bytes: peer_contract::AttachmentByteSize(Some(0)),
        blob_digest: Some(d.repeat(64)),
        draft_blob_digest: Some("e".repeat(64)),
        ..Default::default()
    };
    let sent = SubmitInputRequest {
        workspace_id: "w".into(),
        surface: "desktop".into(),
        input_id: "i".into(),
        text: "你看看呢？".into(),
        attachments: vec![pick("one", "a"), pick("two", "b")],
        runtime_override: None,
        answer_to: None,
        quote_refs: vec![],
    };
    let mut saved = sent.attachments.clone();
    for f in &mut saved {
        f.draft_blob_digest = None;
    }
    let page = ReadConversationResponse {
        ok: true,
        logical_conversation_id: Some("L".into()),
        messages: vec![ConversationMessage {
            id: "m".into(),
            input_id: Some("i".into()),
            role: ConversationRole::User,
            content: sent.text.clone(),
            attachments: saved,
            ..Default::default()
        }],
        ..Default::default()
    };
    let never = |_, _| async { panic!("folder reference must not fetch a blob") };
    assert!(verified(&page, "L", &sent, never).await);
    for case in 0..6 {
        let mut wrong = page.clone();
        let files = &mut wrong.messages[0].attachments;
        match case {
            0 => files.swap(0, 1),
            1 => files[0].blob_digest = Some("d".repeat(64)),
            2 => files[0].local_path = Some("/another".into()),
            3 => files[0].name = "other".into(),
            4 => files[1].text = Some("unchecked".into()),
            _ => files.truncate(1),
        }
        assert!(!verified(&wrong, "L", &sent, never).await);
    }
}
