//! Input gestures on a complete, authenticated tray. A press survives an
//! editor remount, but its write is issued once and never by a lookup.
use super::*;
use crate::rpc::{PeerRpcClient, WorkspaceAccessLevel};
use crate::state::{RuntimeBridge, RuntimeSnapshot, send_check::ClickSource};
use peer_contract::delivery_receipt::{
    CancelQueued, PrioritizeQueued, ReadTrayChange, ResumeQueued, TakeBackQueued,
    TrayAction as Action, TrayChange, TrayEditor, TrayKey, TrayReceipt,
};
use peer_contract::worker_delivery::{
    ExecutionSlotPhaseWire as Phase, QueueDrainPolicyWire as Policy,
    WorkerDeliveryTargetKind as Kind,
};
#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    source: ClickSource,
    key: QueueTargetKey,
    revision: u64,
    epoch: u64,
    active_turn: Option<String>,
    running: bool,
    paused: bool,
}

impl Frame {
    fn select(s: &RuntimeSnapshot, key: &QueueTargetKey, state: &QueueTargetState) -> Option<Self> {
        let ws = &key.workspace_id;
        let source = ClickSource::capture(s, ws)?;
        if *s.access_policies.get(ws)? == WorkspaceAccessLevel::ReadOnly
            || !state.has_authoritative_projection()
            || !matches!(state.slot_phase, Phase::StreamingOrTools | Phase::Idle)
            || state.items.iter().any(|item| {
                item.status != "queued"
                    || item.version == 0
                    || item.target_kind != key.target_kind
                    || item.target_id != key.target_id
            })
            || state.items.is_empty()
        {
            return None;
        }
        let epoch = state.current_epoch;
        let matches = Self::current_target(s, key, &source, epoch);
        matches.then_some(Self {
            key: key.clone(),
            source,
            epoch,
            active_turn: state.active_turn_id.clone(),
            revision: state.state_revision,
            running: state.slot_phase == Phase::StreamingOrTools
                && state.active_turn_id.is_some()
                && state.drain_policy == Policy::Auto
                && state.drain_pause_reason.is_none()
                && !(state.engine_kind == WorkerDeliveryEngineKind::Codex
                    && state.supports_mid_turn_steer),
            paused: key.target_kind == Kind::MainChat
                && state.slot_phase == Phase::Idle
                && state.active_turn_id.is_none()
                && matches!(
                    state.drain_policy,
                    Policy::PausedAfterStop | Policy::PausedAfterFailure
                )
                && state.drain_pause_reason.is_some(),
        })
    }

    fn current_target(
        s: &RuntimeSnapshot,
        key: &QueueTargetKey,
        source: &ClickSource,
        epoch: u64,
    ) -> bool {
        let ws = &key.workspace_id;
        let id = &key.target_id;
        match key.target_kind {
            Kind::MainChat => source.logical == *id,
            Kind::MatterRun => {
                s.matter_details
                    .values()
                    .filter(|d| {
                        d.workspace_id == *ws
                            && !d.is_terminal()
                            && !d.cancel_settling
                            && !d.fenced_sessions.contains(id)
                            && d.runs.iter().any(|r| {
                                r.run_id == *id
                                    && r.session_id == *id
                                    && r.is_active()
                                    && r.state != "stopping"
                                    && r.follow_up_epoch == epoch
                            })
                    })
                    .count()
                    == 1
            }
            Kind::StandaloneWorker => {
                s.bots
                    .iter()
                    .filter(|b| b.workspace_id == *ws)
                    .flat_map(|b| &b.active_workers)
                    .filter(|w| {
                        w.session_id == *id
                            && w.is_standalone
                            && w.matter_id.as_deref().is_none_or(str::is_empty)
                            && w.follow_up_epoch == epoch
                    })
                    .count()
                    == 1
            }
        }
    }

    pub(crate) fn offers(&self, bridge: &RuntimeBridge, action: Action) -> bool {
        (match action {
            Action::SendNow => self.running,
            Action::ResumeQueue => self.paused,
            _ => true,
        }) && bridge
            .read_client
            .get()
            .is_some_and(|(rpc, _)| rpc.supports_tray(action))
    }

    fn freeze(
        &self,
        state: &QueueTargetState,
        row: &QueuedMessageItem,
        action: Action,
        operation_id: String,
        editor: Option<TrayEditor>,
    ) -> Option<TrayChange> {
        if !state.has_authoritative_projection()
            || self.revision != state.state_revision
            || self.epoch != state.current_epoch
            || self.active_turn != state.active_turn_id
            || row.attachment_count as usize != row.attachments.len()
            || row.status != "queued"
            || row.target_kind != self.key.target_kind
            || row.target_id != self.key.target_id
            || state.items.iter().find(|r| r.queue_id == row.queue_id) != Some(row)
            || (action == Action::ResumeQueue && (!self.paused || state.items.first() != Some(row)))
            || (action == Action::SendNow && !self.running)
        {
            return None;
        }
        let req = TrayChange {
            key: TrayKey {
                workspace_id: self.key.workspace_id.clone(),
                target_kind: self.key.target_kind,
                target_id: self.key.target_id.clone(),
                logical_conversation_id: self.source.logical.clone(),
                registration_id: self.source.origin.registration.clone(),
                operation_id,
                action,
            },
            sender: self.source.origin.followup_sender(),
            epoch: state.current_epoch,
            state_revision: self.revision,
            active_turn_id: state.active_turn_id.clone(),
            drain_policy: state.drain_policy,
            pause_reason: state.drain_pause_reason.clone(),
            queue_id: row.queue_id.clone(),
            version: row.version,
            seq: row.seq,
            priority_rank: row.priority_rank,
            content_sha256: peer_core_rpc::queued_item_digest(row)?,
            editor,
        };
        req.valid().then_some(req)
    }
}

// A recreated workspace or a new logical thread has its own reservations.
// A reconnect to the original one can still look up the old answer.
pub(super) type HeldKey = (QueueTargetKey, String, String, Option<u64>);

fn reservation_epoch(key: &QueueTargetKey, epoch: u64) -> Option<u64> {
    (key.target_kind != Kind::MainChat).then_some(epoch)
}

pub(crate) struct Press {
    frame: Frame,
    req: TrayChange,
    started: std::sync::atomic::AtomicBool,
    // Only the selected withdrawal retains a local immutable copy. It
    // cannot enter a composer until the original transfer is confirmed.
    original: Option<QueuedMessageItem>,
}

impl Press {
    fn held_key(&self) -> HeldKey {
        (
            self.frame.key.clone(),
            self.req.key.registration_id.clone(),
            self.req.key.logical_conversation_id.clone(),
            reservation_epoch(&self.frame.key, self.req.epoch),
        )
    }

    fn start_once(&self) -> bool {
        !self.started.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn action(&self) -> Action {
        self.req.key.action
    }
    pub(crate) fn original_source(&self) -> &ClickSource {
        &self.frame.source
    }
    pub(crate) fn original(&self) -> Option<&QueuedMessageItem> {
        self.original.as_ref()
    }
    fn same_subject(&self, source: &ClickSource) -> bool {
        let key = &self.req.key;
        source.origin.workspace == key.workspace_id
            && source.origin.registration == key.registration_id
            && source.logical == key.logical_conversation_id
    }

    fn returned_after_resume(&self, receipt: &TrayReceipt, state: &QueueTargetState) -> bool {
        self.action() == Action::ResumeQueue
            && receipt.matches(&self.req.key)
            && receipt.original == self.req
            && state.has_authoritative_projection()
            && state.state_revision > receipt.state_revision
            && state.slot_phase == Phase::Idle
            && state.active_turn_id.is_none()
            && state.drain_policy == Policy::PausedAfterFailure
            && state.items.first().is_some_and(|row| {
                row.queue_id == self.req.queue_id
                    && row.status == "queued"
                    && row.seq == self.req.seq
                    && row.priority_rank == self.req.priority_rank
                    && row.version == receipt.version + 1
                    && row.attachment_count as usize == row.attachments.len()
                    && peer_core_rpc::queued_item_digest(row).as_ref()
                        == Some(&self.req.content_sha256)
            })
    }

    fn confirms(&self, receipt: &TrayReceipt, state: &QueueTargetState) -> bool {
        if !receipt.matches(&self.req.key)
            || receipt.original != self.req
            || !state.has_authoritative_projection()
            || state.state_revision < receipt.state_revision
            || (self.frame.key.target_kind != Kind::MainChat
                && state.current_epoch != self.req.epoch)
            || (state.state_revision == receipt.state_revision
                && state.queued_count() != Some(receipt.remaining as usize))
        {
            return false;
        }
        let row = state.items.iter().find(|r| r.queue_id == self.req.queue_id);
        match self.action() {
            Action::Cancel | Action::WithdrawToEdit => row.is_none(),
            Action::ResumeQueue => row.map_or(state.state_revision > receipt.state_revision, |i| {
                i.status == "claimed"
                    && i.version == receipt.version
                    && i.seq == self.req.seq
                    && i.priority_rank == self.req.priority_rank
                    && peer_core_rpc::queued_item_digest(i).as_ref()
                        == Some(&self.req.content_sha256)
            }),
            Action::SendNow => match row {
                Some(i) => {
                    i.seq == self.req.seq
                        && i.version >= receipt.version
                        && i.priority_rank >= receipt.priority_rank
                        && peer_core_rpc::queued_item_digest(i).as_ref()
                            == Some(&self.req.content_sha256)
                }
                None => state.state_revision > receipt.state_revision,
            },
        }
    }
}

impl WorkerQueueStore {
    fn reserve(&self, press: Arc<Press>) -> Option<Arc<Press>> {
        let mut held = self.held.write().ok()?;
        let key = press.held_key();
        if held.contains_key(&key) {
            return None;
        }
        held.insert(key, press.clone());
        drop(held);
        self.bump();
        Some(press)
    }

    fn owns(&self, p: &Arc<Press>) -> bool {
        self.held
            .read()
            .is_ok_and(|m| m.get(&p.held_key()).is_some_and(|v| Arc::ptr_eq(p, v)))
    }

    // On the UI thread finish in the same batch as adoption. A skipped
    // write may also release its own unused reservation on the worker.
    pub(crate) fn finish(&self, press: &Arc<Press>) -> bool {
        let Ok(mut held) = self.held.write() else {
            return false;
        };
        let key = press.held_key();
        if !held.get(&key).is_some_and(|p| Arc::ptr_eq(press, p)) {
            return false;
        }
        held.remove(&key);
        drop(held);
        self.bump();
        true
    }
}

pub(crate) enum Outcome {
    Skipped,
    Unconfirmed,
    Returned(ClickSource),
    Applied(ClickSource),
}

impl RuntimeBridge {
    pub(crate) fn tray_frame(
        &self,
        key: &QueueTargetKey,
        state: &QueueTargetState,
    ) -> Option<Frame> {
        let (rpc, _) = self.read_client.get()?;
        let s = self.snapshot.lock().ok()?;
        let frame = Frame::select(&s, key, state)?;
        (self.current_reader(rpc) && frame.source.origin.current(&s, rpc)).then_some(frame)
    }

    pub(crate) fn begin_tray(
        &self,
        frame: &Frame,
        row: &QueuedMessageItem,
        action: Action,
        id: String,
        editor: Option<TrayEditor>,
    ) -> Option<Arc<Press>> {
        let state = self.worker_queues.get(&frame.key);
        if !frame.offers(self, action)
            || self.tray_frame(&frame.key, &state).as_ref() != Some(frame)
        {
            return None;
        }
        let req = frame.freeze(&state, row, action, id, editor)?;
        self.worker_queues.reserve(Arc::new(Press {
            frame: frame.clone(),
            started: Default::default(),
            req,
            original: (action == Action::WithdrawToEdit).then(|| row.clone()),
        }))
    }

    pub(crate) fn held_tray(&self, key: &QueueTargetKey, epoch: u64) -> Option<Arc<Press>> {
        let source = ClickSource::capture(&*self.snapshot.lock().ok()?, &key.workspace_id)?;
        let held_key = (
            key.clone(),
            source.origin.registration,
            source.logical,
            reservation_epoch(key, epoch),
        );
        let held = self.worker_queues.held.read().ok()?.get(&held_key)?.clone();
        self.tray_reader(&held)?;
        Some(held)
    }

    fn tray_reader(&self, press: &Press) -> Option<ClickSource> {
        let (rpc, _) = self.read_client.get()?;
        let s = self.snapshot.lock().ok()?;
        let ws = &press.frame.key.workspace_id;
        let source = ClickSource::capture(&s, ws)?;
        (self.current_reader(rpc)
            && source.origin.current(&s, rpc)
            && press.same_subject(&source)
            && Frame::current_target(&s, &press.frame.key, &source, press.req.epoch)
            && rpc.supports_tray(press.action())
            && *s.access_policies.get(ws)? != WorkspaceAccessLevel::ReadOnly)
            .then_some(source)
    }

    pub(crate) fn tray_still_owned(&self, p: &Arc<Press>, reader: &ClickSource) -> bool {
        self.worker_queues.owns(p) && self.tray_reader(p).as_ref() == Some(reader)
    }

    pub(crate) async fn run_tray(self: &Arc<Self>, p: Arc<Press>, lookup: bool) -> Outcome {
        let lookup = lookup || !p.start_once();
        let Some((rpc, worker)) = self.read_client.get() else {
            if !lookup && self.worker_queues.finish(&p) {
                return Outcome::Skipped;
            }
            return Outcome::Unconfirmed;
        };
        let bridge = self.clone();
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                let Some(reader) = bridge.tray_reader(&p) else {
                    if !lookup && bridge.worker_queues.finish(&p) {
                        return Outcome::Skipped;
                    }
                    return Outcome::Unconfirmed;
                };
                let result = bridge.tray_rpc(&rpc, &p, reader, lookup).await;
                if matches!(result, Outcome::Skipped) {
                    bridge.worker_queues.finish(&p);
                }
                result
            })
            .await
            .unwrap_or(Outcome::Unconfirmed)
    }

    async fn tray_rpc(
        &self,
        rpc: &PeerRpcClient,
        p: &Arc<Press>,
        reader: ClickSource,
        lookup: bool,
    ) -> Outcome {
        let key = &p.frame.key;
        let req = &p.req;
        let current = || self.tray_still_owned(p, &reader);
        if !current() {
            return if lookup {
                Outcome::Unconfirmed
            } else {
                Outcome::Skipped
            };
        }
        let mut answer = None;
        if !lookup {
            if reader != p.frame.source
                || self.tray_frame(key, &self.worker_queues.get(key)).as_ref() != Some(&p.frame)
            {
                return Outcome::Skipped;
            }
            answer = match p.action() {
                Action::Cancel => rpc.call::<CancelQueued>(req).await,
                Action::SendNow => rpc.call::<PrioritizeQueued>(req).await,
                Action::WithdrawToEdit => rpc.call::<TakeBackQueued>(req).await,
                Action::ResumeQueue => rpc.call::<ResumeQueued>(req).await,
            }
            .ok();
        }
        if answer.is_none() && current() {
            answer = rpc.call::<ReadTrayChange>(&req.key).await.ok();
        }
        if !current() {
            return Outcome::Unconfirmed;
        }
        let query = QueueListRequest {
            workspace_id: key.workspace_id.clone(),
            target_kind: key.target_kind,
            target_id: key.target_id.clone(),
        };
        let Ok(list) = rpc.worker_queue_list(&query).await else {
            return Outcome::Unconfirmed;
        };
        let Ok(s) = self.snapshot.lock() else {
            return Outcome::Unconfirmed;
        };
        if !self.current_reader(rpc)
            || !reader.origin.current(&s, rpc)
            || !reader.matches(&s, &key.workspace_id)
            || !list.ok
            || list.workspace_id != key.workspace_id
            || list.target_kind != key.target_kind
            || list.target_id != key.target_id
            || list.slot_phase.is_none()
            || list.has_visible_text.is_none()
            || list.drain_policy.is_none()
            || list.background.is_none()
            || list.state_revision.is_none()
        {
            return Outcome::Unconfirmed;
        }
        let revision = list.state_revision.unwrap_or_default();
        self.worker_queues.apply_list_response(list);
        let state = self.worker_queues.get(key);
        let Some(r) = answer.filter(|r| revision >= r.state_revision) else {
            return Outcome::Unconfirmed;
        };
        if p.returned_after_resume(&r, &state) {
            Outcome::Returned(reader)
        } else if p.confirms(&r, &state) {
            Outcome::Applied(reader)
        } else {
            Outcome::Unconfirmed
        }
    }
}
