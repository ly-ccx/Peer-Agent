//! Fine-grained per-target running-turn message queue store (`MainChat`,
//! `MatterRun`, `StandaloneWorker`).
//!
//! Deliberately decoupled from `RuntimeSnapshot` and `runtime_fields::same_layout`
//! so enqueueing, editing, deleting, reordering, or draining queued messages NEVER
//! triggers a remount of `CenterColumn`, `ScrollView`, `Composer`, `ContextRing`,
//! `RuntimeCapsule`, or `TaskWorkspaceView`.

#![forbid(unsafe_code)]

use crate::rpc::{AttachmentKind, ComposerAttachmentPayload};
use peer_contract::worker_delivery::{
    BackgroundCoordSummaryWire, ExecutionSlotPhaseWire, QueueActionRequest, QueueActionResponse,
    QueueDeltaNotification, QueueDrainPolicyWire, QueueListRequest, QueueListResponse,
    QueuedAttachmentMeta, QueuedMessageItem, WorkerDeliveryEngineKind, WorkerDeliveryTargetKind,
    WorkerQueueActionKind, WorkerSendRequest, WorkerSendResponse,
};
use std::{
    collections::HashMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct QueueTargetKey {
    pub workspace_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
}

impl QueueTargetKey {
    pub fn main_chat(workspace_id: impl Into<String>, conversation_id: impl Into<String>) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            target_kind: WorkerDeliveryTargetKind::MainChat,
            target_id: conversation_id.into(),
        }
    }

    pub fn matter_run(workspace_id: impl Into<String>, run_id: impl Into<String>) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            target_kind: WorkerDeliveryTargetKind::MatterRun,
            target_id: run_id.into(),
        }
    }

    pub fn standalone_worker(
        workspace_id: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            target_kind: WorkerDeliveryTargetKind::StandaloneWorker,
            target_id: session_id.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct QueueTargetState {
    pub engine_kind: WorkerDeliveryEngineKind,
    pub supports_mid_turn_steer: bool,
    pub can_steer_live: bool,
    pub head_state: String,
    pub current_epoch: u64,
    pub revision: u64,
    pub items: Vec<QueuedMessageItem>,
    pub slot_phase: ExecutionSlotPhaseWire,
    pub active_turn_id: Option<String>,
    pub has_visible_text: bool,
    pub drain_policy: QueueDrainPolicyWire,
    pub drain_pause_reason: Option<String>,
    pub state_revision: u64,
    pub background: BackgroundCoordSummaryWire,
}

impl QueueTargetState {
    /// True once Core has published a versioned `ProjectedTurnState` (`state_revision > 0`).
    pub fn has_authoritative_projection(&self) -> bool {
        self.state_revision > 0
    }

    /// Pure derived predicate: whether the foreground execution slot is actively running.
    pub fn is_turn_active(&self) -> bool {
        matches!(
            self.slot_phase,
            ExecutionSlotPhaseWire::Preparing
                | ExecutionSlotPhaseWire::StreamingOrTools
                | ExecutionSlotPhaseWire::AwaitingApproval
                | ExecutionSlotPhaseWire::Stopping
        )
    }

    /// Pure derived predicate: whether `[⏹]` stop CTA should be shown.
    pub fn show_stop_button(&self) -> bool {
        self.is_turn_active()
    }

    /// Pure derived predicate: whether submitting a message must enqueue into the
    /// persistent `排队消息` tray instead of sending directly into the timeline.
    pub fn composer_should_enqueue(&self) -> bool {
        self.is_turn_active() || !self.items.is_empty()
    }

    /// Pure derived predicate: whether the single bottom `正在处理…` slot should show.
    pub fn show_processing_indicator(&self) -> bool {
        matches!(
            self.slot_phase,
            ExecutionSlotPhaseWire::Preparing | ExecutionSlotPhaseWire::StreamingOrTools
        ) && !self.has_visible_text
    }

    /// Pure derived predicate: whether automatic queue drain is paused after Stop or Failure.
    pub fn is_paused(&self) -> bool {
        matches!(
            self.drain_policy,
            QueueDrainPolicyWire::PausedAfterStop | QueueDrainPolicyWire::PausedAfterFailure
        )
    }
}

/// Thread-safe store shared by the Tokio RPC worker and the NSH UI thread.
pub struct WorkerQueueStore {
    targets: RwLock<HashMap<QueueTargetKey, QueueTargetState>>,
    version: AtomicU64,
    next_local_seq: AtomicU64,
    on_change: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Default for WorkerQueueStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkerQueueStore {
    pub fn new() -> Self {
        Self {
            targets: RwLock::new(HashMap::new()),
            version: AtomicU64::new(0),
            next_local_seq: AtomicU64::new(1),
            on_change: RwLock::new(None),
        }
    }

    pub fn set_wake_callback(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.on_change.write() {
            *guard = Some(cb);
        }
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    fn bump(&self) {
        self.version.fetch_add(1, Ordering::Release);
        if let Ok(guard) = self.on_change.read()
            && let Some(cb) = guard.as_ref()
        {
            cb();
        }
    }

    pub fn get(&self, key: &QueueTargetKey) -> QueueTargetState {
        self.targets
            .read()
            .ok()
            .and_then(|map| map.get(key).cloned())
            .unwrap_or_default()
    }

    pub fn apply_delta(&self, delta: QueueDeltaNotification) {
        let key = QueueTargetKey {
            workspace_id: delta.workspace_id,
            target_kind: delta.target_kind,
            target_id: delta.target_id,
        };
        let mut applied = false;
        if let Ok(mut map) = self.targets.write() {
            let entry = map.entry(key).or_default();
            let incoming_state_rev = delta.state_revision.unwrap_or(0);
            if entry.state_revision > 0 && incoming_state_rev <= entry.state_revision {
                return;
            }
            if incoming_state_rev == 0
                && entry.state_revision == 0
                && entry.revision > 0
                && delta.revision < entry.revision
            {
                return;
            }
            entry.engine_kind = delta.engine_kind;
            entry.supports_mid_turn_steer = delta.supports_mid_turn_steer;
            entry.can_steer_live = delta.can_steer_live;
            entry.head_state = delta.head_state;
            entry.current_epoch = delta.current_epoch;
            entry.revision = delta.revision;
            entry.items = delta.items;
            if let Some(phase) = delta.slot_phase {
                entry.slot_phase = phase;
                entry.active_turn_id = delta.active_turn_id;
            } else if incoming_state_rev > 0 {
                entry.active_turn_id = delta.active_turn_id;
            }
            if let Some(has_text) = delta.has_visible_text {
                entry.has_visible_text = has_text;
            }
            if let Some(policy) = delta.drain_policy {
                entry.drain_policy = policy;
                entry.drain_pause_reason = delta.drain_pause_reason;
            } else if incoming_state_rev > 0 {
                entry.drain_pause_reason = delta.drain_pause_reason;
            }
            if incoming_state_rev > 0 {
                entry.state_revision = incoming_state_rev;
            }
            if let Some(bg) = delta.background {
                entry.background = bg;
            }
            applied = true;
        }
        if applied {
            self.bump();
        }
    }

    pub fn apply_list_response(&self, resp: QueueListResponse) {
        if !resp.ok {
            return;
        }
        let key = QueueTargetKey {
            workspace_id: resp.workspace_id,
            target_kind: resp.target_kind,
            target_id: resp.target_id,
        };
        let mut applied = false;
        if let Ok(mut map) = self.targets.write() {
            let entry = map.entry(key).or_default();
            let incoming_state_rev = resp.state_revision.unwrap_or(0);
            if entry.state_revision > 0 && incoming_state_rev <= entry.state_revision {
                return;
            }
            entry.engine_kind = resp.engine_kind;
            entry.supports_mid_turn_steer = resp.supports_mid_turn_steer;
            entry.can_steer_live = resp.can_steer_live;
            entry.head_state = resp.head_state;
            entry.current_epoch = resp.current_epoch;
            entry.items = resp.items;
            if let Some(phase) = resp.slot_phase {
                entry.slot_phase = phase;
                entry.active_turn_id = resp.active_turn_id;
            } else if incoming_state_rev > 0 {
                entry.active_turn_id = resp.active_turn_id;
            }
            if let Some(has_text) = resp.has_visible_text {
                entry.has_visible_text = has_text;
            }
            if let Some(policy) = resp.drain_policy {
                entry.drain_policy = policy;
                entry.drain_pause_reason = resp.drain_pause_reason;
            } else if incoming_state_rev > 0 {
                entry.drain_pause_reason = resp.drain_pause_reason;
            }
            if incoming_state_rev > 0 {
                entry.state_revision = incoming_state_rev;
            }
            if let Some(bg) = resp.background {
                entry.background = bg;
            }
            applied = true;
        }
        if applied {
            self.bump();
        }
    }

    pub fn apply_action_response(&self, key: &QueueTargetKey, resp: &QueueActionResponse) {
        let mut applied = false;
        if let Ok(mut map) = self.targets.write() {
            let entry = map.entry(key.clone()).or_default();
            let incoming_state_rev = resp.state_revision.unwrap_or(0);
            if entry.state_revision > 0 && incoming_state_rev <= entry.state_revision {
                return;
            }
            if !resp.items.is_empty() || resp.remaining_count == 0 {
                entry.items = resp.items.clone();
            }
            if let Some(policy) = resp.drain_policy {
                entry.drain_policy = policy;
                if policy == QueueDrainPolicyWire::Auto {
                    entry.drain_pause_reason = None;
                }
            }
            if incoming_state_rev > 0 {
                entry.state_revision = incoming_state_rev;
            }
            applied = true;
        }
        if applied {
            self.bump();
        }
    }

    /// Frame-0 optimistic insert while `worker.delivery.send` is in flight.
    #[allow(clippy::too_many_arguments)]
    pub fn optimistic_enqueue(
        &self,
        key: &QueueTargetKey,
        queue_id: String,
        text: String,
        attachments: Vec<QueuedAttachmentMeta>,
        engine_kind: WorkerDeliveryEngineKind,
        supports_mid_turn_steer: bool,
        created_at_ms: i64,
    ) {
        let local_seq = self.next_local_seq.fetch_add(1, Ordering::Relaxed);
        let preview_text = build_preview_text(&text, &attachments);
        let item = QueuedMessageItem {
            queue_id: queue_id.clone(),
            target_kind: key.target_kind,
            target_id: key.target_id.clone(),
            seq: local_seq,
            priority_rank: 0,
            preview_text,
            full_text: text,
            attachment_count: attachments.len() as u32,
            attachments,
            created_at_ms,
            can_steer_live: supports_mid_turn_steer,
            supports_mid_turn_steer,
            engine_kind,
            status: "queued".into(),
            version: 0,
        };
        if let Ok(mut map) = self.targets.write() {
            let entry = map.entry(key.clone()).or_default();
            entry.engine_kind = engine_kind;
            entry.supports_mid_turn_steer = supports_mid_turn_steer;
            entry.can_steer_live = supports_mid_turn_steer;
            if entry.head_state.is_empty() {
                entry.head_state = "running".into();
            }
            if !entry
                .items
                .iter()
                .any(|existing| existing.queue_id == queue_id)
            {
                entry.items.push(item);
            }
        }
        self.bump();
    }

    /// Only entries created offline can be removed locally.
    /// Auto-resets a paused queue back to `Auto` once its last item is removed (ADR 176 E7).
    pub fn optimistic_remove(
        &self,
        key: &QueueTargetKey,
        queue_id: &str,
    ) -> Option<QueuedMessageItem> {
        let mut removed = None;
        if let Ok(mut map) = self.targets.write()
            && let Some(entry) = map.get_mut(key)
            && let Some(idx) = entry
                .items
                .iter()
                .position(|it| it.queue_id == queue_id && it.version == 0)
        {
            removed = Some(entry.items.remove(idx));
            if entry.items.is_empty() && !entry.has_authoritative_projection() && entry.is_paused()
            {
                entry.drain_policy = QueueDrainPolicyWire::Auto;
                entry.drain_pause_reason = None;
            }
        }
        if removed.is_some() {
            self.bump();
        }
        removed
    }

    /// Pop the head FIFO item (highest `priority_rank`, lowest `seq`) when a turn finishes
    /// locally in headless tests or local capture harnesses.
    pub fn pop_next_fifo(&self, key: &QueueTargetKey) -> Option<QueuedMessageItem> {
        let mut popped = None;
        if let Ok(mut map) = self.targets.write()
            && let Some(entry) = map.get_mut(key)
            && !entry.items.is_empty()
        {
            let best_idx = entry
                .items
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| {
                    a.priority_rank
                        .cmp(&b.priority_rank)
                        .then_with(|| b.seq.cmp(&a.seq))
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            popped = Some(entry.items.remove(best_idx));
        }
        if popped.is_some() {
            self.bump();
        }
        popped
    }

    /// Promote one queued item to the top of the queue for next-turn priority send.
    pub fn promote_to_front(&self, key: &QueueTargetKey, queue_id: &str) {
        let mut changed = false;
        if let Ok(mut map) = self.targets.write()
            && let Some(entry) = map.get_mut(key)
            && let Some(idx) = entry.items.iter().position(|it| it.queue_id == queue_id)
        {
            let max_rank = entry
                .items
                .iter()
                .map(|it| it.priority_rank)
                .max()
                .unwrap_or(0);
            let mut item = entry.items.remove(idx);
            item.priority_rank = max_rank.saturating_add(10);
            entry.items.insert(0, item);
            changed = true;
        }
        if changed {
            self.bump();
        }
    }
}

pub fn build_preview_text(text: &str, attachments: &[QueuedAttachmentMeta]) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        if let Some(first) = attachments.first() {
            if first.kind == "image" {
                return "[图片]".into();
            }
            return first.name.clone();
        }
        return String::new();
    }
    let single_line = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for (idx, ch) in single_line.chars().enumerate() {
        if idx >= 120 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

pub fn payload_to_queued_meta(att: &ComposerAttachmentPayload) -> QueuedAttachmentMeta {
    let kind = match att.kind {
        AttachmentKind::Image => "image",
        _ => "file",
    };
    QueuedAttachmentMeta {
        id: att.id.clone(),
        name: att.name.clone(),
        kind: kind.into(),
        mime_type: (!att.mime_type.is_empty()).then(|| att.mime_type.clone()),
        // Never leak untrusted local paths when inline image/file data is present.
        path: if att.data_url.is_some() {
            None
        } else {
            att.local_path.clone()
        },
        data_url: att.data_url.clone(),
        size_bytes: att.size_bytes.0,
    }
}

pub fn queued_meta_to_payload(att: &QueuedAttachmentMeta) -> ComposerAttachmentPayload {
    ComposerAttachmentPayload {
        id: att.id.clone(),
        name: att.name.clone(),
        mime_type: att.mime_type.clone().unwrap_or_default(),
        size_bytes: peer_contract::AttachmentByteSize(att.size_bytes),
        kind: if att.kind == "image" {
            AttachmentKind::Image
        } else {
            AttachmentKind::File
        },
        local_path: att.path.clone(),
        data_url: att.data_url.clone(),
        ..Default::default()
    }
}

/// Append restored text to an existing composer draft without ever clobbering
/// newly typed unsent user text (ADR 175 §7).
pub fn merge_restored_draft(existing_draft: &str, restored: &str) -> String {
    let restored_trimmed = restored.trim();
    if restored_trimmed.is_empty() {
        return existing_draft.to_owned();
    }
    if existing_draft.trim().is_empty() {
        restored.to_owned()
    } else {
        format!("{existing_draft}\n{restored}")
    }
}

/// UI-thread signal tick provided via `provide_context` so `queue_strip` reacts
/// solely to queue mutations without subscribing to `RuntimeSnapshot`.
#[derive(Clone, Copy)]
pub struct WorkerQueueTick(pub nsh_core::prelude::Signal<u64>);

impl crate::state::RuntimeBridge {
    pub(crate) async fn worker_delivery_send_rpc(
        &self,
        req: WorkerSendRequest,
    ) -> Option<WorkerSendResponse> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move { rpc.worker_delivery_send(&req).await.ok() })
            .await
            .ok()
            .flatten()
    }

    pub(crate) async fn worker_queue_action_rpc(
        &self,
        req: QueueActionRequest,
    ) -> Option<QueueActionResponse> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move { rpc.worker_queue_action(&req).await.ok() })
            .await
            .ok()
            .flatten()
    }

    pub(crate) fn hydrate_worker_queue(&self, key: QueueTargetKey) {
        // A provisional local tray can render existing rows, but its placeholder
        // is never a valid MainChat identity for a Core read.
        if self.is_embedded_capture()
            || (key.target_kind == WorkerDeliveryTargetKind::MainChat
                && (key.target_id.is_empty() || key.target_id.starts_with("bot:")))
        {
            return;
        }
        let Some((rpc, worker)) = self.read_client.get() else {
            return;
        };
        let rpc = rpc.clone();
        let store = Arc::clone(&self.worker_queues);
        let req = QueueListRequest {
            workspace_id: key.workspace_id,
            target_kind: key.target_kind,
            target_id: key.target_id,
        };
        let _job = worker.spawn(async move {
            if let Ok(resp) = rpc.worker_queue_list(&req).await {
                store.apply_list_response(resp);
            }
        });
    }

    pub(crate) fn dispatch_queue_action(
        &self,
        key: QueueTargetKey,
        action: WorkerQueueActionKind,
        queue_id: Option<String>,
        expected_version: Option<u64>,
        interrupt_current: Option<bool>,
        on_done: impl FnOnce(Option<QueueActionResponse>) + 'static,
    ) {
        let store = Arc::clone(&self.worker_queues);
        let req = QueueActionRequest {
            workspace_id: key.workspace_id.clone(),
            target_kind: key.target_kind,
            target_id: key.target_id.clone(),
            action,
            queue_id,
            expected_version,
            new_text: None,
            interrupt_current,
            operation_id: Some(crate::ui::shell::next_op_id("qact")),
        };
        let bridge = self.clone_handle();
        let _job = nsh_core::prelude::spawn(async move {
            let resp = bridge.worker_queue_action_rpc(req).await;
            if let Some(ref r) = resp
                && r.state_revision.unwrap_or_default() == 0
            {
                store.apply_action_response(&key, r);
            }
            bridge.hydrate_worker_queue(key);
            on_done(resp);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r46_stale_stop_cannot_displace_successor_or_restore_old_tray() {
        for key in [
            QueueTargetKey::main_chat("ws", "logical"),
            QueueTargetKey::matter_run("ws", "run"),
            QueueTargetKey::standalone_worker("ws", "session"),
        ] {
            let store = WorkerQueueStore::new();
            let stopped = QueueDeltaNotification {
                workspace_id: key.workspace_id.clone(),
                target_kind: key.target_kind,
                target_id: key.target_id.clone(),
                slot_phase: Some(ExecutionSlotPhaseWire::Idle),
                drain_policy: Some(QueueDrainPolicyWire::PausedAfterStop),
                state_revision: Some(12),
                items: vec![QueuedMessageItem {
                    queue_id: "remaining".into(),
                    target_kind: key.target_kind,
                    target_id: key.target_id.clone(),
                    version: 1,
                    status: "queued".into(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            store.apply_delta(stopped.clone());
            let paused = store.get(&key);
            assert!(
                paused.is_paused()
                    && !paused.show_processing_indicator()
                    && !paused.show_stop_button()
            );
            assert_eq!(paused.items, stopped.items);
            store.apply_delta(QueueDeltaNotification {
                slot_phase: Some(ExecutionSlotPhaseWire::Preparing),
                active_turn_id: Some("successor".into()),
                items: vec![],
                state_revision: Some(13),
                drain_policy: Some(QueueDrainPolicyWire::Auto),
                ..stopped.clone()
            });
            let running = store.get(&key);
            assert!(running.show_stop_button() && running.show_processing_indicator());
            assert_eq!(running.active_turn_id.as_deref(), Some("successor"));
            for rev in [Some(12), Some(13), None, Some(0)] {
                store.apply_delta(QueueDeltaNotification {
                    state_revision: rev,
                    ..stopped.clone()
                });
                assert_eq!(store.get(&key), running);
                store.apply_list_response(QueueListResponse {
                    ok: true,
                    workspace_id: key.workspace_id.clone(),
                    target_kind: key.target_kind,
                    target_id: key.target_id.clone(),
                    state_revision: rev,
                    items: stopped.items.clone(),
                    slot_phase: stopped.slot_phase,
                    drain_policy: stopped.drain_policy,
                    ..Default::default()
                });
                assert_eq!(store.get(&key), running);
                store.apply_action_response(
                    &key,
                    &QueueActionResponse {
                        ok: true,
                        state_revision: rev,
                        items: stopped.items.clone(),
                        remaining_count: 1,
                        drain_policy: stopped.drain_policy,
                        ..Default::default()
                    },
                );
                assert_eq!(store.get(&key), running);
            }
        }
    }

    #[test]
    fn merge_restored_draft_preserves_existing_typed_text() {
        assert_eq!(merge_restored_draft("", "queued msg"), "queued msg");
        assert_eq!(
            merge_restored_draft("new draft", "queued msg"),
            "new draft\nqueued msg"
        );
    }

    #[test]
    fn optimistic_enqueue_promote_and_fifo_pop_keep_strict_order() {
        let store = WorkerQueueStore::new();
        let key = QueueTargetKey::main_chat("ws-1", "conv-1");
        store.optimistic_enqueue(
            &key,
            "q1".into(),
            "first".into(),
            vec![],
            WorkerDeliveryEngineKind::Codex,
            true,
            100,
        );
        store.optimistic_enqueue(
            &key,
            "q2".into(),
            "second".into(),
            vec![],
            WorkerDeliveryEngineKind::Codex,
            true,
            200,
        );
        assert_eq!(store.get(&key).items.len(), 2);
        assert_eq!(store.pop_next_fifo(&key).unwrap().queue_id, "q1");
        assert_eq!(store.pop_next_fifo(&key).unwrap().queue_id, "q2");
        assert!(store.pop_next_fifo(&key).is_none());
    }
}
