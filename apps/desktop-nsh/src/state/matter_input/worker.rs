//! Text-only Worker clicks. The existing Drafts entry owns the edit and
//! its outstanding originals. Queue observations never write editor text.
use super::*;
use crate::state::{RuntimeSnapshot, send_check::Origin};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, PartialEq)]
pub(crate) struct WorkerInput {
    instance: u64,
    revision: u64,
    origin: Origin,
    session: String,
    pub(in crate::state) request: WorkerSendRequest,
}

#[derive(Clone)]
pub(crate) struct Target {
    pub workspace: String,
    pub session: String,
    pub epoch: u64,
    pub task: Option<(String, String)>,
}

impl Target {
    fn matches(&self, s: &RuntimeSnapshot) -> bool {
        if self.session.is_empty() || self.workspace.is_empty() {
            return false;
        }
        if let Some((mid, run)) = &self.task {
            let Some(detail) = s.matter_details.get(mid) else {
                return false;
            };
            let mut runs = detail.runs.iter().filter(|r| r.run_id == *run);
            detail.workspace_id == self.workspace
                && detail.matter_id == *mid
                && !run.is_empty()
                && !detail.is_terminal()
                && runs.next().is_some_and(|r| {
                    r.session_id == self.session
                        && r.follow_up_epoch == self.epoch
                        && !r.is_read_only
                })
                && runs.next().is_none()
        } else {
            let Some(bot) = s.bots.iter().find(|b| b.workspace_id == self.workspace) else {
                return false;
            };
            let mut active = bot
                .active_workers
                .iter()
                .filter(|w| w.session_id == self.session);
            active.next().is_some_and(|w| {
                w.is_standalone
                    && w.matter_id.as_deref().is_none_or(str::is_empty)
                    && w.follow_up_epoch == self.epoch
            }) && active.next().is_none()
        }
    }

    pub(crate) fn ready(&self, projected: &RuntimeSnapshot, bridge: &RuntimeBridge) -> bool {
        let Some(origin) = Origin::capture(projected, &self.workspace) else {
            return false;
        };
        let Some((rpc, _)) = bridge.read_client.get() else {
            return false;
        };
        bridge
            .snapshot
            .lock()
            .is_ok_and(|s| origin.current(&s, rpc) && self.matches(&s))
    }

    pub(crate) fn session_matches(&self, s: &Value) -> bool {
        self.task.is_none()
            || (s["workspaceId"].as_str() == Some(self.workspace.as_str())
                && s["sessionId"].as_str() == Some(self.session.as_str())
                && s["followUpEpoch"].as_u64() == Some(self.epoch))
    }
}

impl WorkerInput {
    pub(crate) fn current(&self, bridge: &RuntimeBridge) -> bool {
        let Ok(s) = bridge.snapshot.lock() else {
            return false;
        };
        let Some((rpc, _)) = bridge.read_client.get() else {
            return false;
        };
        let Some(epoch) = self.request.expected_epoch else {
            return false;
        };
        self.origin.current(&s, rpc)
            && Target {
                workspace: self.request.workspace_id.clone(),
                session: self.session.clone(),
                epoch,
                task: self
                    .request
                    .matter_id
                    .clone()
                    .map(|mid| (mid, self.request.target_id.clone())),
            }
            .matches(&s)
    }
}

impl Draft {
    pub(crate) fn mount(&mut self) -> u64 {
        static INSTANCE: AtomicU64 = AtomicU64::new(1);
        self.instance = INSTANCE.fetch_add(1, Ordering::Relaxed);
        self.instance
    }

    pub(crate) fn reserve_worker(
        &mut self,
        instance: u64,
        target: &Target,
        snapshot: &RuntimeSnapshot,
        op: String,
        zh: bool,
    ) -> Option<Arc<WorkerInput>> {
        if self.instance != instance
            || self.mode != Mode::Worker
            || !self.expanded
            || self.pending
            || !self.op.is_empty()
            || self.text.trim().is_empty()
            || op.is_empty()
            || self.originals.len() >= 2
            || self
                .originals
                .iter()
                .any(|o| o.request.text == self.text || o.request.operation_id == op)
            || !target.matches(snapshot)
        {
            return None;
        }
        let (target_kind, target_id, matter_id) = match &target.task {
            Some((mid, run)) => (
                WorkerDeliveryTargetKind::MatterRun,
                run.clone(),
                Some(mid.clone()),
            ),
            None => (
                WorkerDeliveryTargetKind::StandaloneWorker,
                target.session.clone(),
                None,
            ),
        };
        let original = Arc::new(WorkerInput {
            instance,
            revision: self.revision,
            origin: Origin::capture(snapshot, &target.workspace)?,
            session: target.session.clone(),
            request: WorkerSendRequest {
                workspace_id: target.workspace.clone(),
                target_kind,
                target_id,
                matter_id,
                operation_id: op.clone(),
                text: self.text.clone(),
                intent: Some(WorkerDeliveryIntent::Followup),
                attachments: Vec::new(),
                expected_epoch: Some(target.epoch),
                ack_unknown_risk: None,
                interrupt_current: None,
            },
        });
        self.originals.push(original.clone());
        self.op = op;
        self.pending = true;
        self.status = if zh {
            "正在提交…"
        } else {
            "Submitting…"
        }
        .into();
        Some(original)
    }

    pub(crate) fn worker_reply(
        &mut self,
        original: &Arc<WorkerInput>,
        reply: &WorkerReply,
        zh: bool,
    ) {
        if self.instance != original.instance
            || self.revision != original.revision
            || !self.pending
            || self.op != original.request.operation_id
            || self.mode != Mode::Worker
            || self.text != original.request.text
            || !self.originals.iter().any(|o| Arc::ptr_eq(o, original))
        {
            return;
        }
        self.pending = false;
        if matches!(reply, WorkerReply::Unsupported) {
            // Only the local write fence, with the entire original still in place.
            self.op.clear();
            self.originals.retain(|o| !Arc::ptr_eq(o, original));
        }
        self.status = reply.label(zh);
    }
}

#[cfg(test)]
mod tests;
