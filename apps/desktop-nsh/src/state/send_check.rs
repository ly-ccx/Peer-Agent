//! Presentation for an unanswered submit. No dispatch payload or authority.
use super::*;
use peer_contract::delivery_receipt::{AdmissionEvidence, OriginalMethod, ReceiptQuery};
use peer_contract::worker_delivery::WorkerDeliveryTargetKind;

/// Captured by the editor mounted for the original target. No fallback to the
/// workspace selected later by the async command loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClickSource {
    pub(super) origin: Origin,
    pub(super) logical: String,
    pub(super) binding: Option<drafts::Binding>,
}

/// Workspace permission is a condition on a local handoff, never a grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    pub(super) workspace: String,
    pub(super) registration: String,
    bot: String,
    generation: u64,
    mount: crate::state_wave4::edits::Source,
    access: WorkspaceAccessLevel,
    access_revision: u64,
    incarnation: u64,
}

impl Origin {
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    pub(super) fn followup_sender(&self) -> peer_contract::delivery_receipt::FollowupSender {
        peer_contract::delivery_receipt::FollowupSender::Desktop {
            client: self.mount.client.to_string(),
            connection: self.mount.connection.to_string(),
            generation: self.mount.generation.to_string(),
            attachment: self.mount.attachment.to_string(),
            access_revision: self.access_revision.to_string(),
            incarnation: self.incarnation.to_string(),
        }
    }

    pub(super) fn registered<'a>(
        s: &'a RuntimeSnapshot,
        ws: &str,
    ) -> Option<(&'a BotListItem, &'a String)> {
        let mut bots = s.bots.iter().filter(|b| b.workspace_id == ws);
        let bot = bots.next()?;
        let registration = bot.profile.registration_id.as_ref()?;
        if !s.connected
            || s.reconnecting
            || bots.next().is_some()
            || registration.trim().is_empty()
            || registration.trim() != registration
        {
            return None;
        }
        Some((bot, registration))
    }

    pub(crate) fn capture(s: &RuntimeSnapshot, ws: &str) -> Option<Self> {
        let (bot, registration) = Self::registered(s, ws)?;
        Some(Self {
            workspace: ws.into(),
            registration: registration.clone(),
            bot: bot.effective_bot_id().to_owned(),
            generation: s.generation,
            mount: s.edits.source,
            access: *s.access_policies.get(ws)?,
            access_revision: *s.access_revisions.get(ws)?,
            incarnation: s.input_origins.get(ws).copied().unwrap_or_default(),
        })
    }

    pub(super) fn current(&self, s: &RuntimeSnapshot, rpc: &PeerRpcClient) -> bool {
        self.mount.valid(rpc, s) && Self::capture(s, &self.workspace).as_ref() == Some(self)
    }
}

// A revoked then restored policy, or L -> sibling -> L, must not make an
// outstanding callback current again. Unrelated publications do not age it.
pub(super) fn invalidate(old: &RuntimeSnapshot, now: &mut RuntimeSnapshot) {
    let changed = old.bots != now.bots;
    // Streaming conversation updates must not rescan the directory for each bot.
    let mut directory = HashMap::new();
    if changed {
        for bot in &now.bots {
            directory
                .entry(&bot.workspace_id)
                .and_modify(|entry| *entry = None)
                .or_insert(Some(bot));
        }
    }
    for bot in &old.bots {
        let ws = &bot.workspace_id;
        if old.access_revisions.get(ws) != now.access_revisions.get(ws)
            || old.access_policies.get(ws) != now.access_policies.get(ws)
            || old.connected != now.connected
            || old.reconnecting != now.reconnecting
            || old
                .conversations
                .get(ws)
                .map(|c| &c.logical_conversation_id)
                != now
                    .conversations
                    .get(ws)
                    .map(|c| &c.logical_conversation_id)
            || (changed
                && directory.get(ws).copied().flatten().is_none_or(|b| {
                    bot.profile.registration_id != b.profile.registration_id
                        || bot.logical_conversation_id != b.logical_conversation_id
                        || bot.history_unavailable() != b.history_unavailable()
                        || bot.effective_bot_id() != b.effective_bot_id()
                }))
        {
            now.input_origins
                .insert(ws.clone(), old.revision.saturating_add(1));
        }
    }
}

impl RuntimeSnapshot {
    pub fn capture_input_source(&self, workspace: &str) -> Option<ClickSource> {
        ClickSource::capture(self, workspace)
    }
}

impl ClickSource {
    pub(super) fn logical_target(s: &RuntimeSnapshot, ws: &str) -> Option<String> {
        let logical = s.main_runtime_conversation_id(ws)?;
        if s.bots
            .iter()
            .any(|b| b.workspace_id == ws && b.history_unavailable())
        {
            return None;
        }
        if s.conversations.get(ws).is_some_and(|c| {
            !c.logical_conversation_id.is_empty() && c.logical_conversation_id != logical
        }) {
            return None;
        }
        Some(logical)
    }

    pub(crate) fn capture(s: &RuntimeSnapshot, ws: &str) -> Option<Self> {
        let logical = Self::logical_target(s, ws)?;
        Some(Self {
            origin: Origin::capture(s, ws)?,
            logical,
            binding: None,
        })
    }

    pub(super) fn matches(&self, s: &RuntimeSnapshot, ws: &str) -> bool {
        Self::capture(s, ws)
            .is_some_and(|now| now.origin == self.origin && now.logical == self.logical)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    workspace: String,
    query: Option<ReceiptQuery>,
    reader: Option<Origin>,
    recovered_attempt: Option<String>,
    waiting: bool,
    recorded: bool,
}

pub(crate) fn unknown(zh: bool) -> &'static str {
    if zh {
        "还不能确认是否送达，不会自动再发。"
    } else {
        "Delivery is unconfirmed. This message won’t be sent again automatically."
    }
}

pub(crate) fn unsupported(zh: bool) -> &'static str {
    if zh {
        "当前版本无法安全发送，未更改当前草稿。"
    } else {
        "This version can’t send safely. Your current draft is unchanged."
    }
}

pub(super) fn same_source(before: &RuntimeSnapshot, now: &RuntimeSnapshot, ws: &str) -> bool {
    let registration = |s: &RuntimeSnapshot| {
        s.bots
            .iter()
            .find(|b| b.workspace_id == ws)
            .and_then(|b| b.profile.registration_id.clone())
    };
    let original = registration(before);
    now.connected
        && !now.reconnecting
        && now.generation == before.generation
        && before.edits.source == now.edits.source
        && before.input_origins.get(ws) == now.input_origins.get(ws)
        && before.access_revisions.get(ws) == now.access_revisions.get(ws)
        && before.access_policies.get(ws) == now.access_policies.get(ws)
        && original.is_some()
        && registration(now) == original
        && before.main_runtime_conversation_id(ws).is_some()
        && before.main_runtime_conversation_id(ws) == now.main_runtime_conversation_id(ws)
}

pub(super) fn identity(s: &RuntimeSnapshot, ws: &str, id: &str) -> Option<ReceiptQuery> {
    let bot = s.bots.iter().find(|b| b.workspace_id == ws)?;
    input_query(
        ws,
        bot.profile.registration_id.clone()?,
        s.main_runtime_conversation_id(ws)?,
        id,
    )
}

fn input_query(
    ws: &str,
    registration_id: String,
    target_id: String,
    id: &str,
) -> Option<ReceiptQuery> {
    let q = ReceiptQuery {
        workspace_id: ws.into(),
        registration_id,
        target_kind: WorkerDeliveryTargetKind::MainChat,
        target_id,
        method: OriginalMethod::Input,
        operation_id: id.into(),
    };
    q.valid().then_some(q)
}

pub(crate) fn label(s: &RuntimeSnapshot, ws: &str, id: &str, zh: bool) -> Option<&'static str> {
    let check = s.send_checks.get(id)?;
    if check.workspace != ws {
        return None;
    }
    if !s.connected
        || check.reader.is_none()
        || check.reader != Origin::capture(s, ws)
        || check.query.is_none()
        || check.query != identity(s, ws, id)
    {
        return Some(unknown(zh));
    }
    if !still_pending(s, check.query.as_ref()?, check.recovered_attempt.as_deref()) {
        return None;
    }
    Some(if check.recovered_attempt.is_some() {
        match (check.waiting, check.recorded, zh) {
            (true, _, true) => "执行中断，正在核对记录",
            (true, _, false) => "Turn interrupted. Checking the record…",
            (_, true, true) => "本机已记录，执行结果待核对",
            (_, true, false) => "Recorded locally. Turn outcome unconfirmed.",
            (_, _, true) => "执行中断，结果待核对",
            (_, _, false) => "Turn interrupted. Outcome unconfirmed.",
        }
    } else if check.waiting {
        if zh {
            "正在核对"
        } else {
            "Checking delivery…"
        }
    } else if check.recorded {
        if zh {
            "本机已记录，尚未确认送达。"
        } else {
            "Recorded locally. Delivery is still unconfirmed."
        }
    } else {
        unknown(zh)
    })
}

/// Only the original lane may report a local pre-frame exit. This is not
/// evidence of a durable negative answer for the operation.
pub(super) fn withheld(
    bridge: &RuntimeBridge,
    ws: &str,
    id: &str,
    source: Option<&ClickSource>,
    expected: drafts::Phase,
) {
    bridge.update_snapshot(|s| {
        if s.send_checks.contains_key(id)
            || !bridge
                .drafts
                .lock()
                .is_ok_and(|mut book| book.withheld(ws, id, source, expected))
        {
            return;
        }
        if let Some(c) = s.conversations.get_mut(ws)
            && source.is_none_or(|src| src.logical == c.logical_conversation_id)
        {
            remove_local_echo(c, id);
        }
        s.command_error = Some(unsupported(s.locale.starts_with("zh")).into());
    });
}

#[cfg(test)]
pub(super) fn refused(bridge: &RuntimeBridge, ws: &str, id: &str) {
    withheld(bridge, ws, id, None, drafts::Phase::Reserved);
}

pub(super) fn claim(bridge: &RuntimeBridge, command: &AppCommand) -> bool {
    let AppCommand::SendBotMessage {
        source,
        workspace_id,
        input_id,
        ..
    } = command
    else {
        return false;
    };
    if !bridge
        .drafts
        .lock()
        .is_ok_and(|mut book| book.transfer(command, true))
    {
        return false;
    }
    let valid = bridge.snapshot.lock().is_ok_and(|s| {
        !s.send_checks.contains_key(input_id)
            && source
                .as_ref()
                .is_some_and(|src| src.matches(&s, workspace_id))
    });
    if !valid {
        withheld(
            bridge,
            workspace_id,
            input_id,
            source.as_ref(),
            drafts::Phase::Consuming,
        );
    }
    valid
}

/// The mounted draft keeps its local locator. A staged file or inline
/// body is submitted without that locator, which cannot attest its bytes.
pub(super) fn submit_attachment(mut file: ComposerAttachmentPayload) -> ComposerAttachmentPayload {
    if (file.kind == AttachmentKind::File && file.blob_digest.is_some())
        || file.draft_blob_digest.is_some()
        || file.data_url.is_some()
        || file.text.is_some()
    {
        file.local_path = None;
    }
    file
}

/// After claim, stop before host activation when the original reader cannot
/// submit. Publication and the last check before the RPC still recheck it.
pub(super) fn preflight(
    bridge: &RuntimeBridge,
    rpc: &PeerRpcClient,
    snapshot: &RuntimeSnapshot,
    source: &ClickSource,
    ws: &str,
    id: &str,
) -> Option<ReceiptQuery> {
    let scope = identity(snapshot, ws, id)
        .filter(|_| admissible(bridge, rpc, snapshot, source, ws, id));
    if scope.is_none() {
        withheld(bridge, ws, id, Some(source), drafts::Phase::Consuming);
    }
    scope
}

pub(super) fn admissible(
    bridge: &RuntimeBridge,
    rpc: &PeerRpcClient,
    s: &RuntimeSnapshot,
    source: &ClickSource,
    ws: &str,
    id: &str,
) -> bool {
    bridge
        .read_client
        .get()
        .is_some_and(|(r, _)| r.instance() == rpc.instance())
        && rpc.supports_scoped_input()
        && source.matches(s, ws)
        && source.origin.current(s, rpc)
        && !s.send_checks.contains_key(id)
}

// Even a matching legacy error cannot rule out an older admission or a
// deliverable duplicate. Only these two positive shapes have a known meaning.
pub(super) fn accepted(reply: &crate::rpc::SubmitInputResponse, id: &str) -> Option<bool> {
    if !reply.ok || reply.input_id.as_deref() != Some(id) || reply.code.is_some() {
        return None;
    }
    match reply.status.as_deref() {
        None => Some(false),
        Some("queued_for_next_turn") => Some(true),
        _ => None,
    }
}

pub(super) mod original;

// Called only after the original command has a queue decision. A tray
// projection does not itself acknowledge a pending conversation message.
pub(super) fn remove_local_echo(conv: &mut ConversationThreadState, id: &str) {
    conv.local_failed_anchors.remove(id);
    conv.messages
        .retain(|m| !(m.id == id && m.delivery_state == DeliveryReceiptState::Sending));
}

/// A busy refusal never acknowledges a tray item. Only show it on the
/// editor that submitted that key and while its host binding is current.
pub(crate) fn composer_refusal(s: &RuntimeSnapshot, id: &str) -> Option<String> {
    let (delivery::Scope::Composer(input, source), message) = s.chat_error.as_ref()? else {
        return None;
    };
    (input == id && source.matches(s, &source.origin.workspace)).then(|| message.clone())
}

pub(super) async fn publish(
    bridge: &RuntimeBridge,
    rpc: &PeerRpcClient,
    source: &ClickSource,
    input: &SubmitInputRequest,
    reply: &crate::rpc::SubmitInputResponse,
    host_active: bool,
) -> Option<bool> {
    let id = input.input_id.as_str();
    let ws = &source.origin.workspace;
    // A pre-admission refusal is conclusive only for this exact scoped handoff. In particular, a
    // stale client, a different input, or an ambiguous failure keeps custody.
    let folder_refused = matches!(
        reply.code.as_deref(),
        Some(
            peer_contract::delivery_receipt::FOLDER_UNAVAILABLE
                | peer_contract::delivery_receipt::FOLDER_MAIN_ONLY
        )
    ) && input
        .attachments
        .iter()
        .any(|a| a.kind == AttachmentKind::Folder);
    let quote_missing = reply.code.as_deref()
        == Some(peer_contract::delivery_receipt::QUEUE_QUOTE_UNAVAILABLE)
        && !input.quote_refs.is_empty();
    let upload_missing = reply.code.as_deref()
        == Some(peer_contract::delivery_receipt::QUEUE_ATTACHMENT_UNAVAILABLE)
        && !input.attachments.is_empty();
    if !reply.ok
        && (reply.code.as_deref() == Some(peer_contract::delivery_receipt::DIRECT_BUSY)
            || folder_refused
            || quote_missing
            || upload_missing)
        && reply.input_id.as_deref() == Some(id)
        && reply.status.is_none()
        && reply.turn_id.is_none()
        && source.binding.is_some()
        && &input.workspace_id == ws
    {
        let mut handled = false;
        bridge.update_snapshot(|s| {
            if !admissible(bridge, rpc, s, source, ws, id)
                || !bridge.drafts.lock().is_ok_and(|mut book| {
                    book.withheld(ws, id, Some(source), drafts::Phase::Consuming)
                })
            {
                return;
            }
            if let Some(conv) = s.conversations.get_mut(ws) {
                remove_local_echo(conv, id);
            }
            let message = match (!input.quote_refs.is_empty(), s.locale.starts_with("zh")) {
                (_, true) if quote_missing => "原消息或其附件不可用。草稿已保留，请重新选择引用。",
                (_, false) if quote_missing => "The quoted message or its attachments are unavailable. Your draft is saved. Select the quote again.",
                (_, true) if upload_missing => "附件原件不可用。草稿已保留，请重新选择附件。",
                (_, false) if upload_missing => "The original attachment is unavailable. Your draft is saved. Select the attachment again.",
                (_, true) if folder_refused=>"未发送，草稿已保留。请在本机主聊移除失效的文件夹并重新选择。",
                (_, false) if folder_refused=>"Not sent. Your draft is saved. Remove and reselect unavailable folders in the local main chat.",
                (true, true) => "引用回复没有发出，草稿已保留。",
                (true, false) => "Quoted reply not sent. Your draft is saved.",
                (false, true) => "这条消息没有发出，草稿已保留。",
                (false, false) => "Message not sent. Your draft is saved.",
            };
            s.chat_error = Some((
                delivery::Scope::Composer(id.to_owned(), Box::new(source.clone())),
                message.into(),
            ));
            handled = true;
        });
        return handled.then_some(false);
    }
    let queued = accepted(reply, id)?;
    let current = || bridge.snapshot.lock().is_ok_and(|s| admissible(bridge, rpc, &s, source, ws, id));
    // The queue and the conversation hold different originals. An optimistic
    // echo, an acknowledgement, or a thumbnail cannot transfer a draft.
    let received = if !queued && source.binding.is_some() && current() {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            original::readback(rpc, ws, &source.logical, input, current),
        )
        .await
        .unwrap_or(false)
    } else {
        false
    };
    let mut published = false;
    bridge.update_snapshot(|s| {
        if !admissible(bridge, rpc, s, source, ws, id) {
            return;
        }
        let Some(clear) = bridge
            .drafts
            .lock()
            .ok()
            .and_then(|mut book| book.receipt(source, id, received.then_some(input)))
        else {
            return;
        };
        published = true;
        if clear {
            s.draft_epoch = s.draft_epoch.wrapping_add(1);
        }
        let Some(conv) = s.conversations.get_mut(ws) else {
            return;
        };
        if queued {
            remove_local_echo(conv, id);
            return;
        }
        conv.local_failed_anchors.remove(id);
        if let Some(msg) = conv
            .messages
            .find_mut(|m| m.id == id || m.input_id.as_deref() == Some(id))
        {
            if !matches!(
                msg.delivery_state,
                DeliveryReceiptState::Responding | DeliveryReceiptState::Replied
            ) {
                msg.delivery_state = if host_active {
                    DeliveryReceiptState::Queued
                } else {
                    DeliveryReceiptState::Blocked
                };
            }
            msg.cards
                .retain(|c| !matches!(c, ConversationCard::Failure(_)));
            msg.turn_id = reply.turn_id.clone();
        }
    });
    published.then_some(queued)
}

fn remember(s: &mut RuntimeSnapshot, ws: &str, id: &str, query: Option<ReceiptQuery>) {
    s.send_checks.entry(id.into()).or_insert(Check {
        workspace: ws.into(),
        query,
        reader: None,
        recovered_attempt: None,
        waiting: false,
        recorded: false,
    });
}

// Close before draining. SendBotMessage is enqueued under the snapshot
// lock, so no successful send can slip behind this final drain. Never
// re-target a discarded command at the currently displayed conversation.
pub(crate) struct Inbox {
    owner: std::sync::Weak<RuntimeBridge>,
    rx: tokio::sync::mpsc::UnboundedReceiver<AppCommand>,
}

impl RuntimeBridge {
    pub(super) fn worker_inbox(&self) -> Inbox {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        if let Ok(mut slot) = self.worker_tx.lock() {
            *slot = Some(tx);
        }
        Inbox {
            owner: self.owner.clone(),
            rx,
        }
    }
}

impl std::ops::Deref for Inbox {
    type Target = tokio::sync::mpsc::UnboundedReceiver<AppCommand>;

    fn deref(&self) -> &Self::Target {
        &self.rx
    }
}

impl std::ops::DerefMut for Inbox {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.rx
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        self.rx.close();
        let Some(bridge) = self.owner.upgrade() else {
            return;
        };
        bridge.update_snapshot(|s| {
            while let Ok(cmd) = self.rx.try_recv() {
                let AppCommand::SendBotMessage {
                    source: Some(source),
                    input_id,
                    workspace_id,
                    ..
                } = cmd
                else {
                    continue;
                };
                let query = input_query(
                    &workspace_id,
                    source.origin.registration,
                    source.logical,
                    &input_id,
                );
                remember(s, &workspace_id, &input_id, query);
            }
        });
    }
}

pub(super) async fn unanswered(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    before: &RuntimeSnapshot,
    ws: &str,
    id: &str,
) {
    let query = identity(before, ws, id);
    bridge.update_snapshot(|s| remember(s, ws, id, query));
    reconcile(rpc, bridge).await;
}

/// Only the current, authenticated projection can supply a cold key. Never
/// create an editable draft from timeline text or an attachment preview.
pub(super) fn restore(s: &mut RuntimeSnapshot, ws: &str) -> bool {
    use peer_contract::projection::AttemptState;
    if !s.connected || s.reconnecting || s.projection_reads.get(ws) != Some(&reads::Read::Confirmed)
    {
        return false;
    }
    let Some(page) = s.projections.get(ws) else {
        return false;
    };
    if page.reset_required
        || s.main_runtime_conversation_id(ws).as_ref() != Some(&page.logical_conversation_id)
    {
        return false;
    }
    let mut keys = std::collections::HashSet::new();
    let mut ambiguous = std::collections::HashSet::new();
    for a in &page.attempts {
        if !keys.insert(&a.input_id) {
            ambiguous.insert(&a.input_id);
        }
    }
    let mut pending = Vec::new();
    for a in &page.attempts {
        if a.state != AttemptState::EffectUnknown
            || a.version == 0
            || a.attempt_id.is_empty()
            || a.parent_attempt_id.is_some()
            || a.superseded_by_attempt_id.is_some()
            || ambiguous.contains(&a.input_id)
            || s.send_checks.contains_key(&a.input_id)
        {
            continue;
        }
        if let Some(query) = identity(s, ws, &a.input_id) {
            pending.push((query, a.attempt_id.clone()));
        }
    }
    let changed = !pending.is_empty();
    for (query, attempt) in pending {
        s.send_checks.insert(
            query.operation_id.clone(),
            Check {
                workspace: ws.into(),
                query: Some(query),
                reader: None,
                recovered_attempt: Some(attempt),
                waiting: false,
                recorded: false,
            },
        );
    }
    changed
}

fn still_pending(s: &RuntimeSnapshot, q: &ReceiptQuery, attempt: Option<&str>) -> bool {
    let Some(attempt) = attempt else { return true };
    s.projection_reads.get(&q.workspace_id) == Some(&reads::Read::Confirmed)
        && s.projections.get(&q.workspace_id).is_some_and(|p| {
            !p.reset_required
                && p.logical_conversation_id == q.target_id
                && p.attempts
                    .iter()
                    .filter(|a| a.input_id == q.operation_id)
                    .count()
                    == 1
                && p.attempts.iter().any(|a| {
                    a.version > 0
                        && a.attempt_id == attempt
                        && a.input_id == q.operation_id
                        && a.parent_attempt_id.is_none()
                        && a.superseded_by_attempt_id.is_none()
                        && a.state == peer_contract::projection::AttemptState::EffectUnknown
                })
        })
}

pub(super) fn owns_attempt(s: &RuntimeSnapshot, ws: &str, attempt: &str) -> bool {
    s.send_checks.values().any(|check| {
        check.workspace == ws
            && check.recovered_attempt.as_deref() == Some(attempt)
            && check
                .query
                .as_ref()
                .is_some_and(|q| still_pending(s, q, Some(attempt)))
            && check
                .query
                .as_ref()
                .is_some_and(|q| identity(s, ws, &q.operation_id).as_ref() == Some(q))
    })
}

fn next_reader(s: &RuntimeSnapshot, id: &str, check: &Check) -> Option<Origin> {
    let q = check.query.as_ref()?;
    let reader = Origin::capture(s, &check.workspace)?;
    (check.reader.as_ref() != Some(&reader)
        && identity(s, &check.workspace, id).as_ref() == Some(q)
        && still_pending(s, q, check.recovered_attempt.as_deref()))
    .then_some(reader)
}

pub(super) async fn reconcile(rpc: &PeerRpcClient, bridge: &RuntimeBridge) {
    if !bridge.current_reader(rpc) {
        return;
    }
    // At most one bounded read per operation and authorized origin.
    // A new grant on the same connection requires its own read.
    let mut work = Vec::new();
    bridge.update_snapshot(|s| {
        if !s.connected || s.reconnecting {
            return;
        }
        for (id, check) in &s.send_checks {
            if let Some(q) = &check.query
                && let Some(reader) = next_reader(s, id, check)
                && reader.current(s, rpc)
            {
                work.push((reader, q.clone(), check.recovered_attempt.clone()));
            }
        }
        for (reader, q, _) in &work {
            if let Some(check) = s.send_checks.get_mut(&q.operation_id) {
                check.reader = Some(reader.clone());
                check.waiting = false;
                check.recorded = false;
            }
        }
    });
    let mut refreshed = std::collections::HashSet::new();
    for (reader, q, attempt) in work {
        let publish = |waiting, recorded| {
            bridge.update_snapshot(|s| {
                if s.connected
                    && !s.reconnecting
                    && reader.current(s, rpc)
                    && identity(s, &q.workspace_id, &q.operation_id).as_ref() == Some(&q)
                    && still_pending(s, &q, attempt.as_deref())
                    && let Some(c) = s.send_checks.get_mut(&q.operation_id)
                    && c.query.as_ref() == Some(&q)
                    && c.reader.as_ref() == Some(&reader)
                {
                    c.waiting = waiting;
                    c.recorded = recorded;
                }
            });
        };
        let s = bridge.snapshot();
        if !bridge.current_reader(rpc)
            || !reader.current(&s, rpc)
            || !s.connected
            || !still_pending(&s, &q, attempt.as_deref())
            || identity(&s, &q.workspace_id, &q.operation_id).as_ref() != Some(&q)
        {
            continue;
        }
        // A lost answer may have left the complete message in the tray,
        // with no foreground attempt. Request the current authorized list
        // separately, once per target. This never supplies a clearing token.
        if cfg!(any(feature = "local-acceptance", feature = "local-daily")) && rpc.supports_scoped_input() {
            let key = worker_queue::QueueTargetKey::main_chat(&q.workspace_id, &q.target_id);
            if refreshed.insert(key.clone()) {
                bridge.hydrate_worker_queue(key);
            }
        }
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            rpc.read_delivery_receipt(&q),
        );
        tokio::pin!(read);
        let result = tokio::select! {
            biased;
            result = &mut read => result,
            _ = tokio::time::sleep(std::time::Duration::from_millis(181)) => {
                publish(true, false);
                read.await
            }
        };
        let recorded = matches!(result, Ok(Ok(ref r)) if r.matches(&q)
            && matches!(&r.evidence, AdmissionEvidence::Recorded { attempt_id, .. } if attempt.as_ref().is_none_or(|expected|expected==attempt_id)));
        if bridge.current_reader(rpc) {
            publish(false, recorded);
        }
    }
}

#[test]
fn only_a_current_scoped_wait_can_show_checking() {
    let mut s = RuntimeSnapshot::default();
    let mut bot = BotListItem {
        workspace_id: "w".into(),
        logical_conversation_id: "L".into(),
        ..Default::default()
    };
    bot.profile.registration_id = Some("bot".into());
    s.bots.push(bot);
    s.connected = true;
    s.generation = 2;
    s.access_policies
        .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
    s.access_revisions.insert("w".into(), 1);
    let reader = Origin::capture(&s, "w");
    let original = identity(&s, "w", "op").unwrap();
    s.send_checks.insert(
        "op".into(),
        Check {
            workspace: "w".into(),
            query: Some(original),
            recovered_attempt: None,
            reader,
            waiting: true,
            recorded: false,
        },
    );
    assert_eq!(label(&s, "w", "op", true), Some("正在核对"));
    assert_eq!(label(&s, "w", "op", false), Some("Checking delivery…"));
    assert_eq!(label(&s, "other", "op", true), None);
    assert_eq!(label(&s, "w", "other", true), None);
    let prior = s.clone();
    s.send_checks.get_mut("op").unwrap().waiting = false;
    assert_eq!(label(&s, "w", "op", false), Some(unknown(false)));
    s.send_checks.get_mut("op").unwrap().recorded = true;
    assert_eq!(
        label(&s, "w", "op", true),
        Some("本机已记录，尚未确认送达。")
    );
    assert!(same_source(&prior, &s, "w"));
    s.edits.source.attachment += 1;
    assert!(!same_source(&prior, &s, "w"));
    assert_eq!(label(&s, "w", "op", true), Some(unknown(true)));
    s = prior.clone();
    s.bots[0].profile.registration_id = Some("other".into());
    assert!(!same_source(&prior, &s, "w"));
    assert_eq!(label(&s, "w", "op", false), Some(unknown(false)));
}

#[test]
fn cold_original_only_tracks_the_projected_unsuperseded_attempt() {
    let mut s = RuntimeSnapshot {
        connected: true,
        generation: 3,
        ..Default::default()
    };
    let mut bot = BotListItem {
        workspace_id: "w".into(),
        logical_conversation_id: "L".into(),
        ..Default::default()
    };
    bot.profile.registration_id = Some("registration".into());
    s.bots.push(bot);
    s.access_policies
        .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
    s.access_revisions.insert("w".into(), 1);
    let click = ClickSource::capture(&s, "w").unwrap();
    s.edits.source.attachment += 1;
    assert_ne!(ClickSource::capture(&s, "w").as_ref(), Some(&click));
    let projection = |state: &str| -> ProjectionSnapshot {
        serde_json::from_value(serde_json::json!({
            "schemaVersion":1,"generation":1,"snapshotSeq":1,"logicalConversationId":"L",
            "segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[
                {"inputId":"first","attemptId":"a","state":state,"version":1,"retryable":false,"actionIds":[]},
                {"inputId":"child","attemptId":"b","parentAttemptId":"b0","state":"effect_unknown","version":1,"retryable":false,"actionIds":[]}
            ],"rail":[],"actions":[],"tombstones":[],"resetRequired":false
        })).unwrap()
    };
    s.projections
        .insert("w".into(), projection("effect_unknown"));
    assert!(!restore(&mut s, "w"));
    s.projection_reads
        .insert("w".into(), reads::Read::Confirmed);
    let mut reset = projection("effect_unknown");
    reset.wire.reset_required = true;
    s.projections.insert("w".into(), reset);
    assert!(!restore(&mut s, "w"));
    let mut multiple = projection("effect_unknown");
    let copy = multiple.wire.attempts[0].clone();
    multiple.wire.attempts.push(copy);
    s.projections.insert("w".into(), multiple);
    assert!(!restore(&mut s, "w"));
    s.projections
        .insert("w".into(), projection("effect_unknown"));
    assert!(restore(&mut s, "w"));
    assert!(!restore(&mut s, "w"));
    assert_eq!(s.send_checks.len(), 1);
    assert!(owns_attempt(&s, "w", "a"));
    assert!(!owns_attempt(&s, "w", "b"));
    let reader = Origin::capture(&s, "w");
    let check = s.send_checks.get_mut("first").unwrap();
    assert_eq!(check.recovered_attempt.as_deref(), Some("a"));
    check.reader = reader;
    check.recorded = true;
    assert_eq!(
        label(&s, "w", "first", true),
        Some("本机已记录，执行结果待核对")
    );
    s.projections.insert("w".into(), projection("answered"));
    assert_eq!(label(&s, "w", "first", false), None);
}

#[test]
fn guard744_no_sender_is_not_unknown() {
    let b = RuntimeBridge::new_isolated();
    let mut book = b.drafts.lock().unwrap();
    let key = book.bot("w", "r", Some("L".into()));
    let original = drafts::Draft { text: "body".into(), ..Default::default() };
    assert!(book.begin(key.clone(), "op", original.clone()));
    drop(book);
    refused(&b, "other", "op");
    assert!(b.drafts.lock().unwrap().awaiting_bot("w", "op"));
    b.send_worker_command(AppCommand::SendBotMessage {
        source: None, workspace_id: "w".into(), input_id: "op".into(),
        text: original.text.clone(), quote: None, attachments: vec![], runtime_override: None,
    });
    let snap = b.snapshot();
    assert!(!snap.send_checks.contains_key("op"));
    assert_eq!(snap.command_error.as_deref(), Some(unsupported(true)));
    let mut book = b.drafts.lock().unwrap();
    assert!(!book.awaiting_bot("w", "op"));
    assert_eq!(book.read(&key), Some(original.clone()));
    assert!(!book.take_accepted(&key, &original));
    assert!(book.begin(key, "explicit-next", original));
}

#[test]
fn guard744_unknown_stays_a_check_even_after_refusal_callback() {
    let b = RuntimeBridge::new_isolated();
    let mut book = b.drafts.lock().unwrap();
    let key = book.bot("w", "r", Some("L".into()));
    let material = drafts::Draft { text: "original".into(), ..Default::default() };
    assert!(book.begin(key.clone(), "op", material.clone()));
    drop(book);
    b.update_snapshot(|s| {
        s.send_checks.insert("op".into(), Check {
            workspace: "w".into(), query: None, reader: None,
            recovered_attempt: None, waiting: false, recorded: false,
        });
    });
    refused(&b, "w", "op");
    assert_eq!(label(&b.snapshot(), "w", "op", false), Some(unknown(false)));
    let mut book = b.drafts.lock().unwrap();
    assert!(book.awaiting_bot("w", "op"));
    assert!(!book.begin(key.clone(), "new", material.clone()));
    assert_eq!(book.read(&key), Some(material));
}

#[test]
fn bind744_waiting_and_recorded_cannot_borrow_restored_access() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.connected = true;
        let mut bot = BotListItem {
            workspace_id: "w".into(),
            logical_conversation_id: "L".into(),
            ..Default::default()
        };
        bot.profile.registration_id = Some("registration".into());
        s.bots.push(bot);
        s.access_policies
            .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
        s.access_revisions.insert("w".into(), 2);
        let reader = Origin::capture(s, "w");
        let query = identity(s, "w", "original");
        s.send_checks.insert(
            "original".into(),
            Check {
                workspace: "w".into(),
                query,
                reader,
                recovered_attempt: None,
                waiting: true,
                recorded: false,
            },
        );
    });
    assert_eq!(
        label(&b.snapshot(), "w", "original", true),
        Some("正在核对")
    );
    let prior = b.snapshot();
    let old = &prior.send_checks["original"];
    assert!(old.query.is_some() && old.reader.is_some());
    assert!(next_reader(&prior, "original", old).is_none());
    b.update_snapshot(|s| {
        s.access_revisions.remove("w");
    });
    assert_eq!(
        label(&b.snapshot(), "w", "original", true),
        Some(unknown(true))
    );
    let revoked = b.snapshot();
    assert!(next_reader(&revoked, "original", &revoked.send_checks["original"]).is_none());
    b.update_snapshot(|s| {
        s.access_revisions.insert("w".into(), 2);
        let check = s.send_checks.get_mut("original").unwrap();
        check.waiting = false;
        check.recorded = true;
    });
    assert_eq!(
        label(&b.snapshot(), "w", "original", false),
        Some(unknown(false))
    );
    assert!(b.snapshot().send_checks.contains_key("original"));
    let mut restored = b.snapshot();
    let check = &restored.send_checks["original"];
    let next = next_reader(&restored, "original", check).expect("new access needs a new read");
    let prior = old.reader.as_ref().unwrap();
    assert_eq!(next.mount, prior.mount);
    assert_eq!(next.generation, prior.generation);
    assert_ne!(next.incarnation, prior.incarnation);
    assert_eq!(check.query, old.query);
    restored.send_checks.get_mut("original").unwrap().reader = Some(next);
    assert!(next_reader(&restored, "original", &restored.send_checks["original"]).is_none());
}

#[cfg(test)]
impl Check {
    pub(super) fn tracks(&self, query: &ReceiptQuery) -> bool {
        self.query.as_ref() == Some(query) && !self.recorded && !self.waiting
    }
}

#[test]
fn proof744_readback_requires_one_exact_plain_user_input() {
    let mut s = RuntimeSnapshot {
        connected: true,
        ..Default::default()
    };
    let mut bot = BotListItem {
        workspace_id: "w".into(),
        logical_conversation_id: "L".into(),
        ..Default::default()
    };
    bot.profile.registration_id = Some("registration".into());
    s.bots.push(bot);
    s.access_policies
        .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
    s.access_revisions.insert("w".into(), 1);
    let source = s.capture_input_source("w").unwrap();
    let mut page = ReadConversationResponse {
        ok: true,
        logical_conversation_id: Some("L".into()),
        messages: vec![ConversationMessage {
            id: "m".into(),
            input_id: Some("input".into()),
            role: ConversationRole::User,
            content: " raw ".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let received_text =
        |page: &ReadConversationResponse, src: &ClickSource, id: &str, text: &str| {
            original::matching_files(page, &src.logical, id, text, &[])
                .is_some_and(|parts| parts.is_empty())
        };
    let exact = |p: &ReadConversationResponse| received_text(p, &source, "input", " raw ");
    assert!(exact(&page));
    assert!(!received_text(&page, &source, "input", "raw"));
    assert!(!received_text(&page, &source, "other", " raw "));
    for change in 0..7 {
        let mut wrong = page.clone();
        match change {
            0 => wrong.logical_conversation_id = Some("sibling".into()),
            1 => wrong.messages[0].role = ConversationRole::Assistant,
            2 => wrong.messages[0].quote = Some(Default::default()),
            3 => wrong.messages[0].attachments.push(Default::default()),
            4 => wrong.messages.clear(),
            5 => wrong.ok = false,
            _ => wrong.messages.push(page.messages[0].clone()),
        }
        assert!(!exact(&wrong), "case {change}");
    }
    let mut answer = page.messages[0].clone();
    answer.role = ConversationRole::Assistant;
    answer.id = "assistant".into();
    page.messages.push(answer);
    assert!(exact(&page));
}
