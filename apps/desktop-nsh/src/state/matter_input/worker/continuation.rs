//! Confirm the exact submitted draft. A newer projection can arrive before
//! the reply, but a different login, conversation or editor never inherits it.
use super::*;
use crate::state::send_check::ClickSource;
use peer_contract::delivery_receipt::*;
use peer_core_rpc::LocalCoreError;

pub(crate) enum Refusal {
    Report,
    Claim,
    Worktree,
    Runtime,
    Stale,
    Invalid,
}
impl Refusal {
    fn from_code(code: &str) -> Option<Self> {
        Some(match code {
            "worker_report_unconfirmed" => Self::Report,
            "worker_delivery_unconfirmed" => Self::Claim,
            "worktree_identity_unavailable" => Self::Worktree,
            "frozen_runtime_unavailable" | "worker_checkpoint_unavailable" => Self::Runtime,
            "session_state_changed" | "follow_up_claimed" => Self::Stale,
            "invalid_input" => Self::Invalid,
            _ => return None,
        })
    }
    pub(crate) fn label(&self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Report, true) => "上一轮汇报尚未核清。请先查看任务记录，草稿已保留。",
            (Self::Claim, true) => "上一条消息的执行状态待核对。已保留草稿，未重复派发。",
            (Self::Worktree, true) => "无法确认原工作区。请检查工作目录，草稿已保留。",
            (Self::Runtime, true) => "无法恢复原执行环境。请核对引擎和线程记录，草稿已保留。",
            (Self::Stale, true) => "线程状态已变化。请查看最新一轮，草稿已保留。",
            (Self::Invalid, true) => "请检查内容和长度，草稿已保留。",
            (Self::Report, false) => "Check the previous report before continuing. Draft kept.",
            (Self::Claim, false) => "Check the previous delivery before continuing. Draft kept.",
            (Self::Worktree, false) => "Check the original working directory. Draft kept.",
            (Self::Runtime, false) => "Check the original engine and thread history. Draft kept.",
            (Self::Stale, false) => "The thread changed. Check the latest round. Draft kept.",
            (Self::Invalid, false) => "Check the message and its length. Draft kept.",
        }
    }
}

impl Draft {
    pub(super) fn continuation(
        &self,
        s: &RuntimeSnapshot,
        t: &Target,
        mid: &str,
        run: &str,
        origin: &Origin,
        op: &str,
    ) -> Option<ContinuationOrigin> {
        if !self.files.is_empty() {
            return None;
        }
        let key = FollowupKey {
            workspace_id: t.workspace.clone(),
            registration_id: origin.registration.clone(),
            logical_conversation_id: ClickSource::logical_target(s, &t.workspace)?,
            matter_id: mid.into(),
            run_id: run.into(),
            session_id: t.session.clone(),
            epoch: t.epoch.to_string(),
            operation_id: op.into(),
        };
        let source = ContinuationOrigin {
            key,
            sender: origin.followup_sender(),
            input_instance: self.instance.to_string(),
            draft_revision: self.revision.to_string(),
            content_sha256: peer_core_rpc::followup_digest(&self.text, &[]),
        };
        source.valid().then_some(source)
    }
}

impl WorkerInput {
    pub(crate) fn is_continuation(&self) -> bool {
        self.continuation.is_some()
    }

    pub(crate) fn same_thread_source(&self, b: &RuntimeBridge) -> bool {
        let Some(frozen) = &self.continuation else {
            return false;
        };
        let Some((rpc, _)) = b.read_client.get() else {
            return false;
        };
        let k = &frozen.key;
        b.snapshot.lock().is_ok_and(|s| {
            self.origin.current(&s, rpc)
                && ClickSource::logical_target(&s, &k.workspace_id).as_ref()
                    == Some(&k.logical_conversation_id)
                && s.matter_details.get(&k.matter_id).is_some_and(|m| {
                    m.workspace_id == k.workspace_id
                        && m.matter_id == k.matter_id
                        && m.runs.iter().any(|r| {
                            r.session_id == k.session_id
                                && (r.follow_up_epoch
                                    == self.request.expected_epoch.unwrap_or_default()
                                    || self.request.expected_epoch.and_then(|e| e.checked_add(1))
                                        == Some(r.follow_up_epoch))
                        })
                })
        })
    }
}

impl RuntimeBridge {
    /// Only reports the negotiated interface. Individual requests still check their own source.
    pub(crate) fn matter_continuation_negotiated(&self) -> bool {
        self.read_client
            .get()
            .is_some_and(|(rpc, _)| rpc.supports_continuation())
    }

    pub(crate) async fn submit_continuation(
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
                let Some(origin) = original.continuation.as_ref() else {
                    return WorkerReply::Unsupported;
                };
                if !original.current(&bridge)
                    || !original.same_thread_source(&bridge)
                    || !original.request.attachments.is_empty()
                    || !rpc.supports_continuation()
                {
                    return WorkerReply::Unsupported;
                }
                let req = MatterContinuation {
                    origin: origin.clone(),
                    text: original.request.text.clone(),
                };
                let k = &origin.key;
                let answer = match rpc.call::<ContinueMatterWorker>(&req).await {
                    Ok(answer) => Some(answer),
                    Err(error) => {
                        if let LocalCoreError::Rpc(e) = error
                            && let Some(reason) = Refusal::from_code(&e.message)
                        {
                            return WorkerReply::NotReserved(reason);
                        }
                        // A lost reply can only trigger an exact lookup. Never re-send.
                        if !original.same_thread_source(&bridge) {
                            return WorkerReply::Unknown;
                        }
                        rpc.call::<ReadMatterContinuation>(k).await.ok()
                    }
                };
                if !original.same_thread_source(&bridge) {
                    return WorkerReply::Unknown;
                }
                bridge.send_worker_command(AppCommand::LoadMatterDetail {
                    workspace_id: k.workspace_id.clone(),
                    matter_id: k.matter_id.clone(),
                });
                match answer {
                    Some(a) if a.original == *origin && a.matches(k) => {
                        WorkerReply::Reserved(Box::new(a))
                    }
                    _ => WorkerReply::Unknown,
                }
            })
            .await
            .unwrap_or(WorkerReply::Unknown)
    }
}
