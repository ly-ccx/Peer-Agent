//! Fine-grained per-target running-turn message queue store (`MainChat`,
//! `MatterRun`, `StandaloneWorker`).
//!
//! Deliberately decoupled from `RuntimeSnapshot` and `runtime_fields::same_layout`
//! so enqueueing, editing, deleting, reordering, or draining queued messages NEVER
//! triggers a remount of `CenterColumn`, `ScrollView`, `Composer`, `ContextRing`,
//! `RuntimeCapsule`, or `TaskWorkspaceView`.

#![forbid(unsafe_code)]

#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub(crate) mod controls;

use crate::rpc::{AttachmentKind, ComposerAttachmentPayload};
use peer_contract::worker_delivery::{
    BackgroundCoordSummaryWire, ExecutionSlotPhaseWire, QueueActionRequest, QueueActionResponse,
    QueueDeltaNotification, QueueDrainPolicyWire, QueueListRequest, QueueListResponse,
    QueuedAttachmentMeta, QueuedMessageItem, WorkerDeliveryEngineKind, WorkerDeliveryTargetKind,
    WorkerQueueActionKind,
};
#[cfg(not(feature = "local-acceptance"))]
use peer_contract::worker_delivery::WorkerSendResponse;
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

    /// Daily continuation keeps the delivery queue of the original session.
    /// The physical run still identifies the selected execution and its controls.
    pub(crate) fn for_matter_worker(workspace: &str, run: &crate::rpc::MatterRunItem) -> Self {
        let continued = cfg!(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        )) && run.follow_up_epoch > 0;
        let address = if continued { &run.session_id } else { &run.run_id };
        Self::matter_run(workspace, address)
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
    // Never populated by a list, notification or an optimistic in-flight row.
    local: Option<LocalOrigin>,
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
    pub needs_refresh: bool,
    // A late list must cover every observed gap before counts are usable.
    pub refresh_floor: u64,
}

impl QueueTargetState {
    /// True once Core has published a versioned `ProjectedTurnState` (`state_revision > 0`).
    pub fn has_authoritative_projection(&self) -> bool {
        self.state_revision > 0 && !self.needs_refresh
    }

    pub fn queued_count(&self) -> Option<usize> {
        self.has_authoritative_projection().then(|| {
            self.items.iter().filter(|item| item.status == "queued").count()
        })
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
        self.has_authoritative_projection() && (self.slot_phase == ExecutionSlotPhaseWire::Preparing
            || (self.slot_phase == ExecutionSlotPhaseWire::StreamingOrTools && !self.has_visible_text))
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
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    held: RwLock<HashMap<controls::HeldKey, Arc<controls::Press>>>,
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
            #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
            held: RwLock::new(HashMap::new()),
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

    pub(super) fn invalidate(&self, before: &super::RuntimeSnapshot, now: &super::RuntimeSnapshot) {
        let changed_host = before.edits.source.attachment != now.edits.source.attachment
            || before.generation != now.generation;
        let changed_reader = cfg!(any(feature = "local-acceptance", feature = "local-daily"))
            && before.input_origins != now.input_origins;
        if !changed_host && !changed_reader && before.bots == now.bots {
            return;
        }
        let Ok(mut map) = self.targets.write() else { return };
        let count = map.len();
        let mut masked = false;
        map.retain(|key, state| {
            if changed_host { return false; }
            let registration = |s: &super::RuntimeSnapshot| s.bots.iter()
                .find(|b| b.workspace_id == key.workspace_id)
                .and_then(|b| b.profile.registration_id.clone());
            let previous = registration(before);
            if previous.is_none() || previous != registration(now) {
                return false;
            }
            // The original stays in Core. Keep only the revision floor until
            // a new authorized list covers it. Never consume local drafts here.
            if changed_reader
                && before.input_origins.get(&key.workspace_id) != now.input_origins.get(&key.workspace_id)
                && state.state_revision > 0
            {
                *state = QueueTargetState {
                    needs_refresh: true,
                    refresh_floor: state.refresh_floor.max(state.state_revision),
                    ..Default::default()
                };
                masked = true;
            }
            true
        });
        let changed = masked || count != map.len();
        drop(map);
        if changed { self.bump(); }
    }

    pub fn apply_delta(&self, delta: QueueDeltaNotification) {
        self.reduce(delta, false);
    }

    pub(super) fn notification(&self, delta: QueueDeltaNotification) -> bool {
        // A push carries no registration or read-grant version. Use its
        // revision as a floor, never its payload as a restored original.
        let hint = cfg!(any(feature = "local-acceptance", feature = "local-daily"));
        self.reduce_frame(delta, false, hint)
    }

    pub(super) fn reduce(&self, delta: QueueDeltaNotification, full: bool) -> bool {
        self.reduce_frame(delta, full, false)
    }

    fn reduce_frame(&self, delta: QueueDeltaNotification, full: bool, hint: bool) -> bool {
        let key = QueueTargetKey {
            workspace_id: delta.workspace_id,
            target_kind: delta.target_kind,
            target_id: delta.target_id,
        };
        let Ok(mut map) = self.targets.write() else { return false };
        let current = map.entry(key.clone()).or_default();
        let revision = delta.state_revision.unwrap_or_default();
        if revision != 0 && revision < current.state_revision {
            return false;
        }
        let mut seen = std::collections::HashSet::new();
        let complete = !hint && revision > 0 && revision <= i64::MAX as u64
            && delta.slot_phase.is_some() && delta.has_visible_text.is_some()
            && delta.drain_policy.is_some() && delta.background.is_some()
            && delta.items.iter().all(|row| row.target_kind == key.target_kind
                && row.target_id == key.target_id && !row.queue_id.is_empty()
                && seen.insert(row.queue_id.as_str()) && row.version > 0
                && matches!(row.status.as_str(), "queued" | "claimed"));
        let mut next = QueueTargetState {
            local: None,
            engine_kind: delta.engine_kind,
            supports_mid_turn_steer: delta.supports_mid_turn_steer,
            can_steer_live: delta.can_steer_live,
            head_state: delta.head_state,
            current_epoch: delta.current_epoch,
            // Transport order isn't a business revision.
            revision: current.revision,
            items: delta.items,
            slot_phase: delta.slot_phase.unwrap_or_default(),
            active_turn_id: delta.active_turn_id,
            has_visible_text: delta.has_visible_text.unwrap_or_default(),
            drain_policy: delta.drain_policy.unwrap_or_default(),
            drain_pause_reason: delta.drain_pause_reason,
            state_revision: revision,
            background: delta.background.unwrap_or_default(),
            needs_refresh: false,
            refresh_floor: 0,
        };
        let gap = !full && (current.needs_refresh || (current.state_revision > 0
            && revision > current.state_revision.saturating_add(1)));
        let mut previous = current.clone();
        previous.needs_refresh = false;
        previous.refresh_floor = 0;
        let conflict = revision == current.state_revision && previous != next;
        let refresh = !complete || gap || conflict || revision < current.refresh_floor;
        if refresh {
            let floor = current.refresh_floor;
            if revision <= i64::MAX as u64 {
                current.refresh_floor = current.refresh_floor.max(revision);
            }
            if current.needs_refresh {
                return hint && current.refresh_floor > floor;
            }
            current.needs_refresh = true;
        } else {
            if next == *current {
                return false;
            }
            next.revision = if full { current.revision } else { delta.revision };
            *current = next;
        }
        drop(map);
        self.bump();
        refresh
    }

    fn unavailable(&self, key: &QueueTargetKey, requested_revision: u64) {
        let Ok(mut map) = self.targets.write() else { return };
        let Some(row) = map.get_mut(key) else { return };
        if row.state_revision != requested_revision || row.needs_refresh { return; }
        row.needs_refresh = true;
        row.refresh_floor = row.refresh_floor.max(requested_revision);
        drop(map);
        self.bump();
    }

    pub fn apply_list_response(&self, resp: QueueListResponse) {
        if !resp.ok {
            return;
        }
        self.reduce(QueueDeltaNotification {
            workspace_id: resp.workspace_id,
            target_kind: resp.target_kind,
            target_id: resp.target_id,
            engine_kind: resp.engine_kind,
            supports_mid_turn_steer: resp.supports_mid_turn_steer,
            can_steer_live: resp.can_steer_live,
            head_state: resp.head_state,
            current_epoch: resp.current_epoch,
            revision: 0,
            items: resp.items,
            slot_phase: resp.slot_phase,
            active_turn_id: resp.active_turn_id,
            has_visible_text: resp.has_visible_text,
            drain_policy: resp.drain_policy,
            drain_pause_reason: resp.drain_pause_reason,
            state_revision: resp.state_revision,
            background: resp.background,
        }, true);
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
        self.insert_local(
            key, queue_id, text, attachments, engine_kind, supports_mid_turn_steer,
            created_at_ms, None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_local(
        &self,
        key: &QueueTargetKey,
        queue_id: String,
        text: String,
        attachments: Vec<QueuedAttachmentMeta>,
        engine_kind: WorkerDeliveryEngineKind,
        supports_mid_turn_steer: bool,
        created_at_ms: i64,
        origin: Option<LocalOrigin>,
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
            main_original: None,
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
            if entry.state_revision != 0 || entry.needs_refresh || entry.refresh_floor != 0 {
                return;
            }
            if entry.items.iter().any(|existing| existing.queue_id == queue_id) {
                return;
            }
            if entry.items.is_empty() {
                entry.local = origin;
            } else if entry.local != origin {
                // A mixed slot has no proof that every item is ours.
                entry.local = None;
            }
            entry.engine_kind = engine_kind;
            entry.supports_mid_turn_steer = supports_mid_turn_steer;
            entry.can_steer_live = supports_mid_turn_steer;
            if entry.head_state.is_empty() {
                entry.head_state = "running".into();
            }
            entry.items.push(item);
        }
        self.bump();
    }

    fn take_local(
        &self,
        key: &QueueTargetKey,
        origin: &LocalOrigin,
        expected: &QueuedMessageItem,
        action: LocalAction<'_>,
    ) -> bool {
        let Ok(mut map) = self.targets.write() else { return false };
        let Some(slot) = map.get_mut(key) else { return false };
        if slot.local.as_ref() != Some(origin)
            || slot.state_revision != 0 || slot.needs_refresh || slot.refresh_floor != 0
            || slot.is_paused() || slot.slot_phase != ExecutionSlotPhaseWire::Idle
            || expected.target_kind != key.target_kind || expected.target_id != key.target_id
            || expected.queue_id.is_empty() || expected.version != 0 || expected.status != "queued"
        {
            return false;
        }
        let Some(index) = slot.items.iter().position(|row| row == expected) else {
            return false;
        };
        let row = &slot.items[index];
        if let LocalAction::Withdraw(accept) = action {
            // Metadata cannot prove a complete original. Do not convert, trim
            // or merge. The editor must accept while the exact row is held.
            if row.main_original.is_some()
                || row.attachment_count != 0
                || !row.attachments.is_empty()
                || row.full_text.trim().is_empty()
                || !accept(&row.full_text)
            {
                return false;
            }
        }
        slot.items.remove(index);
        true
    }

    /// Pop the head FIFO item (highest `priority_rank`, lowest `seq`) when a turn finishes
    /// locally in headless tests or local capture harnesses.
    pub fn pop_next_fifo(&self, key: &QueueTargetKey) -> Option<QueuedMessageItem> {
        let mut popped = None;
        if let Ok(mut map) = self.targets.write()
            && let Some(entry) = map.get_mut(key)
            && entry.state_revision == 0 && !entry.needs_refresh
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
            && entry.state_revision == 0 && !entry.needs_refresh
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalOrigin {
    registration: String,
    access_revision: u64,
    access: crate::rpc::WorkspaceAccessLevel,
    editor: String,
}

pub(crate) enum LocalAction<'a> {
    Withdraw(&'a dyn Fn(&str) -> bool),
    Delete,
}

/// UI-thread signal tick provided via `provide_context` so `queue_strip` reacts
/// solely to queue mutations without subscribing to `RuntimeSnapshot`.
#[derive(Clone, Copy)]
pub struct WorkerQueueTick(pub nsh_core::prelude::Signal<u64>);

impl crate::state::RuntimeBridge {
    fn local_origin(
        &self,
        s: &super::RuntimeSnapshot,
        key: &QueueTargetKey,
        editor: &str,
    ) -> Option<LocalOrigin> {
        let ws = &key.workspace_id;
        if ws.is_empty() || editor.is_empty() || key.target_id.is_empty()
            || self.has_rpc_client() || self.started.load(Ordering::Acquire)
            || self.is_embedded_capture() || s.connected || s.reconnecting || s.generation != 0
            || s.edits.source != Default::default()
            || *s.access_policies.get(ws)? == crate::rpc::WorkspaceAccessLevel::ReadOnly
            || (key.target_kind == WorkerDeliveryTargetKind::MainChat
                && (key.target_id.starts_with("bot:")
                    || s.main_runtime_conversation_id(ws).as_ref() != Some(&key.target_id)))
        {
            return None;
        }
        let mut bots = s.bots.iter().filter(|b| b.workspace_id == *ws);
        let registration = bots.next()?.profile.registration_id.clone()?;
        if registration.is_empty() || bots.next().is_some() {
            return None;
        }
        Some(LocalOrigin {
            registration,
            access_revision: *s.access_revisions.get(ws)?,
            access: *s.access_policies.get(ws)?,
            editor: editor.to_owned(),
        })
    }

    // B has no production producer of unsent tray drafts. Keep the positive
    // fixture separate from optimistic_enqueue; it cannot attest to non-dispatch.
    #[cfg(test)]
    pub(crate) fn seed_unsent_draft(
        &self,
        key: &QueueTargetKey,
        editor: &str,
        text: &str,
        attachments: Vec<QueuedAttachmentMeta>,
    ) {
        let source = self.local_origin(&self.snapshot(), key, editor).expect("isolated origin");
        self.worker_queues.insert_local(
            key, "unsent".into(), text.into(), attachments, WorkerDeliveryEngineKind::Peer,
            false, 1, Some(source),
        );
    }

    // Lock order is the same as update_snapshot -> invalidate. The UI caller
    // batches signal writes so observers only run after both locks are released.
    pub(crate) fn take_local_row(
        &self,
        key: &QueueTargetKey,
        editor: &str,
        row: &QueuedMessageItem,
        action: LocalAction<'_>,
    ) -> bool {
        let Ok(snapshot) = self.snapshot.lock() else { return false };
        let Some(origin) = self.local_origin(&snapshot, key, editor) else { return false };
        let done = self.worker_queues.take_local(key, &origin, row, action);
        drop(snapshot);
        if done {
            self.worker_queues.bump();
        }
        done
    }

    #[cfg(not(feature = "local-acceptance"))]
    pub(crate) async fn worker_delivery_send_rpc(
        self: &Arc<Self>,
        original: Arc<super::matter_input::WorkerInput>,
    ) -> Result<WorkerSendResponse, peer_core_rpc::LocalCoreError> {
        let disconnected = || peer_core_rpc::LocalCoreError::Disconnected {
            reason: "Worker connection unavailable".into(),
        };
        let (rpc, worker) = self.read_client.get().ok_or_else(disconnected)?;
        let rpc = rpc.clone();
        let bridge = self.clone();
        worker
            .spawn(async move {
                if !original.current(&bridge) {
                    return Err(disconnected());
                }
                rpc.worker_delivery_send(&original.request).await
            })
            .await
            .map_err(|_| disconnected())?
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
        self.read_queued_input(key, None);
    }

    pub(super) fn read_queued_input(
        &self,
        key: QueueTargetKey,
        submission: Option<(super::send_check::ClickSource, String)>,
    ) {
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
        let requested_revision = store.get(&key).state_revision;
        let req = QueueListRequest {
            workspace_id: key.workspace_id.clone(),
            target_kind: key.target_kind,
            target_id: key.target_id.clone(),
        };
        let bridge = self.clone_handle();
        let before = bridge.snapshot();
        let scoped = cfg!(any(feature = "local-acceptance", feature = "local-daily"));
        if scoped && (!rpc.supports_scoped_input()
            || !before.capture_input_source(&key.workspace_id).is_some_and(|source|
                (key.target_kind != WorkerDeliveryTargetKind::MainChat || source.logical == key.target_id)
                    && source.origin.current(&before, &rpc)))
        {
            return;
        }
        let source = (before.generation, before.edits.source);
        let origin = before.input_origins.get(&req.workspace_id).copied();
        let registration = before.bots.iter().find(|b| b.workspace_id == req.workspace_id)
            .and_then(|b| b.profile.registration_id.clone());
        let _job = worker.spawn(async move {
            let result = rpc.worker_queue_list(&req).await;
            // Serialize adoption with invalidate. No RPC or editor callback
            // while holding the snapshot lock.
            let Ok(now) = bridge.snapshot.lock() else { return };
            if !bridge.current_reader(&rpc) || !now.connected || now.reconnecting
                || (scoped && (!rpc.supports_scoped_input() || !now.edits.source.valid(&rpc, &now)))
                || source != (now.generation, now.edits.source)
                || origin != now.input_origins.get(&req.workspace_id).copied()
                || registration.is_none() || now.bots.iter().find(|b| b.workspace_id == req.workspace_id)
                    .and_then(|b| b.profile.registration_id.as_ref()) != registration.as_ref()
            {
                return;
            }
            match result {
                Ok(resp) if resp.ok && resp.target_id == req.target_id
                    && resp.workspace_id == req.workspace_id && resp.target_kind == req.target_kind => {
                    let revision = resp.state_revision;
                    store.apply_list_response(resp);
                    drop(now);
                    // Only the fresh list requested for this specific submission
                    // can complete it. A notification or mount-time list cannot.
                    if let (Some((source, id)), Some(revision)) = (submission, revision)
                        && key == QueueTargetKey::main_chat(&source.origin.workspace, &source.logical)
                    {
                        bridge.confirm_queue_custody(&rpc, &source, &id, revision);
                    }
                }
                _ => store.unavailable(&key, requested_revision),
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
        if !self.worker_queues.get(&key).has_authoritative_projection() {
            on_done(None);
            return;
        }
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
            bridge.finish_queue_action(key, resp, on_done);
        });
    }

    fn finish_queue_action(
        &self,
        key: QueueTargetKey,
        resp: Option<QueueActionResponse>,
        on_done: impl FnOnce(Option<QueueActionResponse>),
    ) {
        // An action response lacks complete target coverage.
        if resp.is_some() {
            self.hydrate_worker_queue(key);
        }
        on_done(resp);
    }
}

#[cfg(test)]
pub(crate) mod stop_regression;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    #[test]
    fn all_three_scoped_trays_hide_originals_after_access_changes_until_fresh_read() {
        for key in super::stop_regression::targets() {
            let mut old = crate::state::RuntimeSnapshot::default();
            let mut bot = crate::rpc::BotListItem { workspace_id: "ws".into(), ..Default::default() };
            bot.profile.registration_id = Some("registration".into());
            old.bots.push(bot);
            let mut changed = old.clone();
            changed.input_origins.insert("ws".into(), 2);
            let store = WorkerQueueStore::new();
            let (_stopped, mut latest) = super::stop_regression::start_successor(&store, &key);
            latest.items.push(QueuedMessageItem { queue_id: "q".into(), version: 1,
                target_kind: key.target_kind, target_id: key.target_id.clone(),
                full_text: "private".into(), status: "queued".into(), ..Default::default() });
            latest.state_revision = Some(14);
            super::stop_regression::apply(&store, latest.clone(), true);
            assert_eq!(store.get(&key).items.len(), 1);
            store.invalidate(&old, &changed);
            assert!(store.get(&key).items.is_empty());
            latest.state_revision = Some(15);
            store.notification(latest.clone());
            assert!(store.get(&key).items.is_empty());
            assert_eq!(store.get(&key).refresh_floor, 15);
            super::stop_regression::apply(&store, latest.clone(), true);
            assert_eq!(store.get(&key).items, latest.items);
        }
    }

    #[test]
    fn r46_stale_stop_cannot_displace_successor_or_restore_old_tray() {
        use super::stop_regression::{apply, start_successor, targets};

        for key in targets() {
            for full in [false, true] {
                for rev in [Some(12), Some(13), None, Some(0)] {
                    let store = WorkerQueueStore::new();
                    let (mut stopped, successor) = start_successor(&store, &key);
                    let running = store.get(&key);
                    apply(&store, successor.clone(), full);
                    assert_eq!(store.get(&key), running);

                    stopped.state_revision = rev;
                    apply(&store, stopped, full);
                    let mut expected = running.clone();
                    if rev != Some(12) {
                        expected.needs_refresh = true;
                        if rev == Some(13) {
                            expected.refresh_floor = running.refresh_floor.max(13);
                        }
                    }
                    assert_eq!(store.get(&key), expected, "{key:?} full={full} rev={rev:?}");
                }
            }

            // Keep one uninterrupted sequence too. Neither an old full read nor
            // a matching delta can resolve a gap. An authoritative list can.
            let store = WorkerQueueStore::new();
            let (mut stopped, successor) = start_successor(&store, &key);
            let running = store.get(&key);
            let mut pending = running.clone();
            pending.needs_refresh = true;
            pending.refresh_floor = running.refresh_floor.max(13);
            for rev in [Some(13), None, Some(0), Some(12)] {
                stopped.state_revision = rev;
                for full in [false, true] {
                    apply(&store, stopped.clone(), full);
                    assert_eq!(store.get(&key), pending);
                }
                store.apply_delta(successor.clone());
                assert_eq!(store.get(&key), pending);
            }
            apply(&store, successor.clone(), true);
            assert_eq!(store.get(&key), running);

            // A later gap sets a higher floor. Older conflicting and unversioned
            // stops must not lower it, even when delivered as full snapshots.
            store.apply_delta(QueueDeltaNotification {
                state_revision: Some(15),
                ..successor
            });
            pending.refresh_floor = 15;
            assert_eq!(store.get(&key), pending);
            for rev in [Some(13), None, Some(0)] {
                stopped.state_revision = rev;
                for full in [false, true] {
                    apply(&store, stopped.clone(), full);
                    assert_eq!(store.get(&key), pending);
                }
            }
        }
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

#[test]
fn queued_only_and_incomplete_snapshots_cannot_replace_the_last_complete_view() {
    let store = WorkerQueueStore::new();
    let key = QueueTargetKey::main_chat("w", "L");
    let row = |id: &str, status: &str| QueuedMessageItem {
        queue_id: id.into(), target_kind: key.target_kind, target_id: "L".into(),
        version: 1, status: status.into(), ..Default::default()
    };
    let original = QueueDeltaNotification {
        workspace_id: "w".into(), target_id: "L".into(), target_kind: key.target_kind,
        state_revision: Some(4), slot_phase: Some(ExecutionSlotPhaseWire::Preparing),
        has_visible_text: Some(false), drain_policy: Some(QueueDrainPolicyWire::Auto),
        items: vec![row("a", "queued"), row("b", "claimed")],
        background: Some(Default::default()), ..Default::default()
    };
    store.apply_delta(original.clone());
    assert_eq!(store.get(&key).queued_count(), Some(1));
    let mut bad = original.clone();
    bad.items.clear();
    bad.state_revision = Some(3);
    store.apply_delta(bad.clone());
    assert_eq!(store.get(&key).queued_count(), Some(1));
    for version in [None, Some(0), Some(4), Some(7)] {
        bad.state_revision = version;
        assert!(store.reduce(bad.clone(), false));
        assert!(!store.reduce(bad.clone(), false));
        assert_eq!(store.get(&key).items, original.items);
        assert_eq!(store.get(&key).queued_count(), None);
        let mut restored = original.clone();
        if version == Some(7) {
            assert!(!store.reduce(original.clone(), true));
            assert_eq!(store.get(&key).queued_count(), None);
            restored.state_revision = Some(7);
        }
        assert!(!store.reduce(restored, true));
        assert_eq!(store.get(&key).queued_count(), Some(1));
    }
    bad.state_revision = Some(8);
    assert!(!store.reduce(bad, true));
    assert_eq!(store.get(&key).queued_count(), Some(0));
}

#[test]
fn failed_queue_read_keeps_rows_without_invalidating_a_newer_projection() {
    let store = WorkerQueueStore::new();
    let key = QueueTargetKey::main_chat("w", "L");
    let full = QueueDeltaNotification {
        workspace_id: "w".into(),
        target_id: "L".into(),
        target_kind: key.target_kind,
        state_revision: Some(8),
        slot_phase: Some(ExecutionSlotPhaseWire::Preparing),
        has_visible_text: Some(false),
        drain_policy: Some(QueueDrainPolicyWire::Auto),
        background: Some(Default::default()),
        items: vec![QueuedMessageItem {
            queue_id: "original".into(),
            target_kind: key.target_kind,
            target_id: "L".into(),
            version: 1,
            status: "queued".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    store.apply_delta(full.clone());
    store.unavailable(&key, 7);
    assert_eq!(store.get(&key).queued_count(), Some(1));
    store.unavailable(&key, 8);
    assert_eq!(store.get(&key).queued_count(), None);
    assert_eq!(store.get(&key).items, full.items);
    store.reduce(full, true);
    assert_eq!(store.get(&key).queued_count(), Some(1));
}

#[cfg(test)]
mod draftguard {
    use super::*;
    use crate::state::RuntimeBridge;
    use crate::rpc::{BotListItem, WorkspaceAccessLevel};
    use std::cell::Cell;

    fn setup() -> (Arc<RuntimeBridge>, QueueTargetKey) {
        let b = RuntimeBridge::new_isolated();
        b.update_snapshot(|s| {
            let mut bot = BotListItem {
                workspace_id: "w".into(), logical_conversation_id: "L".into(),
                ..Default::default()
            };
            bot.profile.registration_id = Some("r".into());
            s.bots.push(bot);
            s.access_revisions.insert("w".into(), 1);
            s.access_policies.insert("w".into(), WorkspaceAccessLevel::FullAccess);
        });
        (b, QueueTargetKey::main_chat("w", "L"))
    }

    fn refuses(b: &RuntimeBridge, key: &QueueTargetKey, old: &QueuedMessageItem) {
        let before = b.worker_queues.get(key);
        assert_eq!(before.items.len(), 1);
        let accept = |_: &str| -> bool { panic!("stale material reached editor") };
        assert!(!b.take_local_row(key, "L", old, LocalAction::Withdraw(&accept)));
        assert!(!b.take_local_row(key, "L", old, LocalAction::Delete));
        assert_eq!(b.worker_queues.get(key), before);
    }

    #[test]
    fn guard744_transfer_is_once_and_conditional() {
        let (b, k) = setup();
        b.seed_unsent_draft(&k, "L", "  原 文\n", vec![]);
        let before = b.worker_queues.get(&k);
        let row = &before.items[0];
        let calls = Cell::new(0);
        let accept = |text: &str| {
            assert_eq!(text, "  原 文\n");
            calls.set(calls.get() + 1);
            calls.get() > 1
        };
        assert!(!b.take_local_row(&k, "other", row, LocalAction::Withdraw(&accept)));
        assert_eq!(calls.get(), 0);
        assert!(!b.take_local_row(&k, "L", row, LocalAction::Withdraw(&accept)));
        assert_eq!(calls.get(), 1);
        assert_eq!(b.worker_queues.get(&k), before);
        assert!(b.take_local_row(&k, "L", row, LocalAction::Withdraw(&accept)));
        assert!(!b.take_local_row(&k, "L", row, LocalAction::Withdraw(&accept)));
        assert_eq!(calls.get(), 2);
        assert!(b.worker_queues.get(&k).items.is_empty());
    }

    #[test]
    fn guard744_zero_alone_never_proves_unsent() {
        let (b, k) = setup();
        b.worker_queues.optimistic_enqueue(
            &k, "op".into(), "text".into(), vec![], WorkerDeliveryEngineKind::Peer, false, 1,
        );
        let row = &b.worker_queues.get(&k).items[0];
        assert_eq!(row.version, 0);
        refuses(&b, &k, row);
    }

    #[test]
    fn guard744_read_only_then_new_grant() {
        let (b, k) = setup();
        b.seed_unsent_draft(&k, "L", "draft", vec![]);
        let row = &b.worker_queues.get(&k).items[0];
        b.update_snapshot(|s| {
            s.access_policies.insert("w".into(), WorkspaceAccessLevel::ReadOnly);
        });
        refuses(&b, &k, row);
        b.update_snapshot(|s| {
            s.access_revisions.insert("w".into(), 2);
            s.access_policies.insert("w".into(), WorkspaceAccessLevel::FullAccess);
        });
        refuses(&b, &k, row);
    }

    #[test]
    fn guard744_revoked_scope() {
        let (b, k) = setup();
        b.seed_unsent_draft(&k, "L", "draft", vec![]);
        let row = &b.worker_queues.get(&k).items[0];
        b.update_snapshot(|s| { s.access_policies.remove("w"); });
        refuses(&b, &k, row);
    }

    #[test]
    fn guard744_exact_row_before_delete_or_edit() {
        let (b, k) = setup();
        b.seed_unsent_draft(&k, "L", " A ", vec![]);
        let row = &b.worker_queues.get(&k).items[0];
        let mut stale = row.clone();
        stale.full_text = "A".into();
        refuses(&b, &k, &stale);
        stale = row.clone();
        stale.seq += 1;
        refuses(&b, &k, &stale);
        assert!(b.take_local_row(&k, "L", row, LocalAction::Delete));
        assert!(b.worker_queues.get(&k).items.is_empty());
    }

    #[test]
    fn guard744_same_id_and_reordered_occurrences() {
        let (b, k) = setup();
        let file = |id: &str, data: &str| QueuedAttachmentMeta {
            id: id.into(), name: "same".into(), size_bytes: Some(1), data_url: Some(data.into()),
            ..Default::default()
        };
        let a = file("a", "x");
        let original = vec![a.clone(), file("b", "y"), a];
        b.seed_unsent_draft(&k, "L", " A ", original.clone());
        let row = &b.worker_queues.get(&k).items[0];
        assert_eq!(row.attachments, original);
        let mut stale = row.clone();
        stale.attachments[1] = file("b", "z");
        refuses(&b, &k, &stale);
        stale = row.clone();
        stale.attachments.swap(0, 1);
        refuses(&b, &k, &stale);
        stale = row.clone();
        stale.attachments.pop();
        refuses(&b, &k, &stale);
        // A correct delete is separate from the unsupported withdrawal.
        assert!(b.take_local_row(&k, "L", row, LocalAction::Delete));
    }

    #[test]
    fn guard744_zero_to_positive_and_claimed() {
        let (b, k) = setup();
        b.seed_unsent_draft(&k, "L", "draft", vec![]);
        let old = &b.worker_queues.get(&k).items[0];
        for (version, status) in [(1, "queued"), (2, "claimed")] {
            let mut row = old.clone();
            row.version = version;
            row.status = status.into();
            b.worker_queues.apply_delta(QueueDeltaNotification {
                workspace_id: k.workspace_id.clone(), target_kind: k.target_kind,
                target_id: k.target_id.clone(), state_revision: Some(version),
                items: vec![row.clone()], slot_phase: Some(ExecutionSlotPhaseWire::Preparing),
                has_visible_text: Some(false), drain_policy: Some(QueueDrainPolicyWire::Auto),
                background: Some(Default::default()), ..Default::default()
            });
            let before = b.worker_queues.get(&k);
            assert!(before.has_authoritative_projection());
            assert_eq!(before.items, vec![row.clone()]);
            refuses(&b, &k, old);
            refuses(&b, &k, &row);
            assert!(b.worker_queues.pop_next_fifo(&k).is_none());
            assert_eq!(b.worker_queues.get(&k), before);
        }
    }
}
