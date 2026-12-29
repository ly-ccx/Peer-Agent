//! Isolated desktop only. Observe the live plan before a press. Neither the
//! observation nor a matching row on its own authorizes clearing the editor.
use super::*;
use crate::rpc::PeerRpcClient;
use crate::state::worker_queue::QueueTargetKey;
use peer_contract::delivery_receipt::*;
use peer_contract::worker_delivery::{QueueListRequest, QueuedMessageItem};
#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Selection {
    origin: Origin,
    subject: FollowupSubject,
    conversation: String,
    task: Option<Task>,
}

#[derive(Clone, PartialEq, Eq)]
struct Task {
    plan: String,
    attempt: String,
    revision: u64,
    brief: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Observed {
    selected: Selection,
    plan: FollowupPlan,
}

impl Observed {
    pub(super) fn current(&self, s: &RuntimeSnapshot, rpc: &PeerRpcClient) -> bool {
        self.selected.same_receiver(s, rpc)
    }
}

impl Target {
    pub(crate) fn selection(&self, s: &RuntimeSnapshot) -> Option<Selection> {
        if !self.matches(s) {
            return None;
        }
        let source = s.capture_input_source(&self.workspace)?;
        let (target, conversation, task) = match &self.task {
            Some((matter_id, run_id)) => {
                let d = s.matter_details.get(matter_id)?;
                let r = d.runs.iter().find(|r| &r.run_id == run_id)?;
                if !r.is_active()
                    || r.state == "stopping"
                    || d.cancel_settling
                    || d.fenced_sessions.contains(&self.session)
                {
                    return None;
                }
                (
                    FollowupTarget::MatterRun {
                        matter_id: matter_id.clone(),
                        run_id: run_id.clone(),
                    },
                    r.worker_conversation_id.clone()?,
                    Some(Task {
                        plan: r.plan_id.clone()?,
                        attempt: r.attempt_id.clone()?,
                        revision: d.revision,
                        brief: d.brief_revision,
                    }),
                )
            }
            None => {
                let bot = s.bots.iter().find(|b| b.workspace_id == self.workspace)?;
                let w = bot
                    .active_workers
                    .iter()
                    .find(|w| w.session_id == self.session)?;
                (
                    FollowupTarget::StandaloneWorker,
                    w.worker_conversation_id.clone()?,
                    None,
                )
            }
        };
        let subject = FollowupSubject {
            workspace_id: self.workspace.clone(),
            registration_id: source.origin.registration.clone(),
            logical_conversation_id: source.logical,
            session_id: self.session.clone(),
            epoch: self.epoch.to_string(),
            target,
        };
        (subject.valid() && !conversation.is_empty()).then_some(Selection {
            origin: source.origin,
            subject,
            conversation,
            task,
        })
    }
}

impl Selection {
    fn bind(&self, plan: FollowupPlan) -> Option<Arc<Observed>> {
        if !plan.matches(&self.subject) || plan.conversation_id != self.conversation {
            return None;
        }
        match (&self.task, &plan.version) {
            (
                Some(t),
                FollowupVersion::MatterRun {
                    matter_revision,
                    brief_revision,
                    ..
                },
            ) if t.plan == plan.plan_id
                && t.attempt == plan.attempt_id
                && t.revision.to_string() == *matter_revision
                && t.brief.to_string() == *brief_revision => {}
            (None, FollowupVersion::StandaloneWorker { .. }) => {}
            _ => return None,
        }
        Some(Arc::new(Observed {
            selected: self.clone(),
            plan,
        }))
    }

    fn current(&self, s: &RuntimeSnapshot, rpc: &PeerRpcClient) -> bool {
        self.live(s, rpc).as_ref() == Some(self)
    }

    // Enqueuing changes the matter revision. The reply can arrive on
    // either side of that publication. Accept a newer revision for reading
    // this exact answer only, never for issuing a write against the old plan.
    fn same_receiver(&self, s: &RuntimeSnapshot, rpc: &PeerRpcClient) -> bool {
        self.live(s, rpc)
            .is_some_and(|live| self.matches_after_press(live))
    }

    fn matches_after_press(&self, mut live: Selection) -> bool {
        if let (Some(current), Some(frozen)) = (&mut live.task, &self.task) {
            if current.revision < frozen.revision {
                return false;
            }
            current.revision = frozen.revision;
        }
        &live == self
    }

    fn live(&self, s: &RuntimeSnapshot, rpc: &PeerRpcClient) -> Option<Selection> {
        let subject = &self.subject;
        if !self.origin.current(s, rpc) || !rpc.supports_followup(self.task.is_some()) {
            return None;
        }
        (Target {
            workspace: subject.workspace_id.clone(),
            session: subject.session_id.clone(),
            epoch: 0,
            task: match &subject.target {
                FollowupTarget::MatterRun { matter_id, run_id } => {
                    Some((matter_id.clone(), run_id.clone()))
                }
                FollowupTarget::StandaloneWorker => None,
            },
        })
        .selection(s)
    }

    pub(crate) async fn observe(&self, bridge: &RuntimeBridge) -> Option<Arc<Observed>> {
        let (rpc, worker) = bridge.read_client.get()?;
        if !self.current(&bridge.snapshot(), rpc) {
            return None;
        }
        let client = rpc.clone();
        let subject = self.subject.clone();
        let plan = worker
            .spawn(async move { client.call::<ReadFollowupPlan>(&subject).await })
            .await
            .ok()?
            .ok()?;
        if !self.current(&bridge.snapshot(), rpc) {
            return None;
        }
        self.bind(plan)
    }
}

enum Submission {
    Matter(MatterFollowup),
    Standalone(StandaloneFollowup),
}

impl Submission {
    // The only recovery operation after an ambiguous write is a lookup of
    // the same key. The reply still has to identify the entire frozen input.
    async fn once(
        self,
        rpc: &PeerRpcClient,
        current: impl Fn() -> bool,
    ) -> Option<FollowupDecision> {
        match self {
            Self::Matter(req) => {
                let reply = match rpc.call::<QueueMatterFollowup>(&req).await {
                    Ok(r) => r,
                    Err(_) if current() => {
                        rpc.call::<ReadMatterFollowup>(&req.origin.key).await.ok()?
                    }
                    Err(_) => return None,
                };
                (reply.matches(&req.origin.key) && reply.origin == req.origin)
                    .then_some(reply.decision)
            }
            Self::Standalone(req) => {
                let key = req.origin.key();
                let reply = match rpc.call::<QueueStandaloneFollowup>(&req).await {
                    Ok(r) => r,
                    Err(_) if current() => rpc.call::<ReadStandaloneFollowup>(&key).await.ok()?,
                    Err(_) => return None,
                };
                (reply.matches(&key) && reply.origin == req.origin).then_some(reply.decision)
            }
        }
    }
}

impl WorkerInput {
    fn confirmed(
        &self,
        decision: &FollowupDecision,
        epoch: u64,
        revision: u64,
        items: &[QueuedMessageItem],
    ) -> Option<u32> {
        let r = &self.request;
        let FollowupDecision::QueuedForNextTurn {
            delivery_id,
            seq,
            state_revision,
            queued,
            ..
        } = decision
        else {
            return None;
        };
        if !decision.valid_for(&r.operation_id)
            || Some(epoch) != r.expected_epoch
            || revision < state_revision.parse::<u64>().ok()?
        {
            return None;
        }
        let mut rows = items.iter().filter(|i| &i.queue_id == delivery_id);
        let first = rows.next()?;
        (rows.next().is_none()
            && first.target_kind == r.target_kind
            && first.target_id == r.target_id
            && first.status == "queued"
            && first.version == 1
            && first.seq.to_string() == *seq
            && first.full_text == r.text
            && first.attachment_count as usize == r.attachments.len()
            && first.attachments == r.attachments)
            .then_some(*queued)
    }

    async fn send_bound(&self, bridge: &RuntimeBridge, rpc: &PeerRpcClient) -> WorkerReply {
        let Some(observed) = self.observed.as_ref() else {
            return WorkerReply::Unsupported;
        };
        let current = || {
            bridge.snapshot.lock().is_ok_and(|s| {
                bridge.current_reader(rpc) && observed.selected.same_receiver(&s, rpc)
            })
        };
        let Some(submission) = self.submission() else {
            return WorkerReply::Unsupported;
        };
        if !bridge
            .snapshot
            .lock()
            .is_ok_and(|s| bridge.current_reader(rpc) && observed.selected.current(&s, rpc))
        {
            return WorkerReply::Unsupported;
        }
        let Some(decision) = submission.once(rpc, current).await else {
            return WorkerReply::Unknown;
        };
        if !current() || !matches!(decision, FollowupDecision::QueuedForNextTurn { .. }) {
            return WorkerReply::Unknown;
        }
        let req = QueueListRequest {
            workspace_id: self.request.workspace_id.clone(),
            target_kind: self.request.target_kind,
            target_id: self.request.target_id.clone(),
        };
        let Ok(list) = rpc.worker_queue_list(&req).await else {
            return WorkerReply::Unknown;
        };
        let Ok(now) = bridge.snapshot.lock() else {
            return WorkerReply::Unknown;
        };
        if !bridge.current_reader(rpc)
            || !observed.selected.same_receiver(&now, rpc)
            || !list.ok
            || list.workspace_id != req.workspace_id
            || list.target_id != req.target_id
            || list.target_kind != req.target_kind
            || list.slot_phase.is_none()
            || list.has_visible_text.is_none()
            || list.drain_policy.is_none()
            || list.background.is_none()
        {
            return WorkerReply::Unknown;
        }
        let rev = list.state_revision.unwrap_or_default();
        let exact = self.confirmed(&decision, list.current_epoch, rev, &list.items);
        bridge.worker_queues.apply_list_response(list);
        let state = bridge.worker_queues.get(&QueueTargetKey {
            workspace_id: req.workspace_id,
            target_kind: req.target_kind,
            target_id: req.target_id,
        });
        if let Some(count) = exact
            && state.has_authoritative_projection()
            && state.state_revision >= rev
            && self.confirmed(
                &decision,
                state.current_epoch,
                state.state_revision,
                &state.items,
            ) == exact
        {
            return WorkerReply::Acquired(count);
        }
        WorkerReply::Unknown
    }
}

impl RuntimeBridge {
    pub(crate) async fn worker_direct_submit(
        self: &Arc<Self>,
        original: Arc<WorkerInput>,
    ) -> WorkerReply {
        let Some((rpc, worker)) = self.read_client.get() else {
            return WorkerReply::Unsupported;
        };
        let rpc = rpc.clone();
        let bridge = self.clone();
        worker
            .spawn(async move {
                let reply = original.send_bound(&bridge, &rpc).await;
                // The admission advances the task version. Refresh the
                // existing projection before another press can use it.
                if let Some(matter_id) = &original.request.matter_id
                    && original.current(&bridge)
                    && matches!(reply, WorkerReply::Acquired(_) | WorkerReply::Unknown)
                {
                    crate::state::hydrate_matter_detail(
                        &rpc,
                        &bridge,
                        &original.request.workspace_id,
                        matter_id,
                        crate::state::HydrationOrigin::BackgroundSync,
                    )
                    .await;
                }
                reply
            })
            .await
            .unwrap_or(WorkerReply::Unknown)
    }
}

impl WorkerInput {
    fn submission(&self) -> Option<Submission> {
        let observed = self.observed.as_ref()?;
        let plan = &observed.plan;
        let s = &plan.subject;
        let r = &self.request;
        if observed.selected.origin != self.origin
            || s.workspace_id != r.workspace_id
            || s.session_id != self.session
            || r.expected_epoch != Some(0)
            || r.intent != Some(WorkerDeliveryIntent::Followup)
            || r.interrupt_current.is_some()
            || r.ack_unknown_risk.is_some()
            || self.files.len() != r.attachments.len()
            || !self
                .files
                .iter()
                .map(crate::state::worker_queue::payload_to_queued_meta)
                .eq(r.attachments.iter().cloned())
        {
            return None;
        }
        let attachments = self
            .files
            .iter()
            .map(followup_image)
            .collect::<Option<Vec<_>>>()?;
        let text = r.text.clone();
        if !FollowupImage::valid_message(&text, &attachments) {
            return None;
        }
        let content_sha256 = peer_core_rpc::followup_digest(&text, &attachments);
        let operation_id = r.operation_id.clone();
        let sender = self.origin.followup_sender();
        let input_instance = self.instance.to_string();
        let draft_revision = self.revision.to_string();
        match (&s.target, &plan.version) {
            (
                FollowupTarget::MatterRun { matter_id, run_id },
                FollowupVersion::MatterRun {
                    matter_revision,
                    brief_revision,
                    checkpoint_version,
                },
            ) if r.target_kind == WorkerDeliveryTargetKind::MatterRun
                && r.matter_id.as_ref() == Some(matter_id)
                && &r.target_id == run_id =>
            {
                let origin = FollowupOrigin {
                    key: FollowupKey {
                        workspace_id: s.workspace_id.clone(),
                        registration_id: s.registration_id.clone(),
                        logical_conversation_id: s.logical_conversation_id.clone(),
                        matter_id: matter_id.clone(),
                        run_id: run_id.clone(),
                        session_id: s.session_id.clone(),
                        epoch: s.epoch.clone(),
                        operation_id,
                    },
                    sender,
                    plan_id: plan.plan_id.clone(),
                    attempt_id: plan.attempt_id.clone(),
                    execution_generation: plan.execution_generation.clone(),
                    conversation_id: plan.conversation_id.clone(),
                    matter_revision: matter_revision.clone(),
                    brief_revision: brief_revision.clone(),
                    checkpoint_version: checkpoint_version.clone(),
                    input_instance,
                    draft_revision,
                    content_sha256,
                };
                origin.valid().then_some(Submission::Matter(MatterFollowup {
                    origin,
                    text,
                    attachments,
                }))
            }
            (FollowupTarget::StandaloneWorker, FollowupVersion::StandaloneWorker { .. })
                if r.target_kind == WorkerDeliveryTargetKind::StandaloneWorker
                    && r.matter_id.is_none()
                    && r.target_id == self.session =>
            {
                let origin = StandaloneOrigin {
                    plan: plan.clone(),
                    sender,
                    operation_id,
                    input_instance,
                    draft_revision,
                    content_sha256,
                };
                origin
                    .valid()
                    .then_some(Submission::Standalone(StandaloneFollowup {
                        origin,
                        text,
                        attachments,
                    }))
            }
            _ => None,
        }
    }
}
