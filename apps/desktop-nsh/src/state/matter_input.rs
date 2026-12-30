//! Matter & sub-Worker composer input state:
//! - `Mode::Worker`: preserve the original follow-up while checking the target.
//!   Legacy delivery does not grant a negotiated Worker write.
//! - `Mode::Bot`: queued for the hosting Bot's main chat (`project.bot.submitInput`).
//! - `Mode::Note` / `Mode::Revision` / `Mode::Decision`: Matter comment, revision, or gate answer.
use super::{AppCommand, RuntimeBridge};
use std::sync::Arc;
mod worker;
use peer_contract::worker_delivery::{
    WorkerDeliveryEngineKind, WorkerDeliveryIntent, WorkerDeliveryTargetKind, WorkerSendRequest,
};
#[cfg(not(feature = "local-acceptance"))]
use peer_contract::worker_delivery::{WorkerDeliveryOutcomeKind, WorkerSendResponse};
use serde_json::{Value, json};
pub(crate) use worker::{Target, WorkerInput};
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Mode {
    #[default]
    Note,
    Worker,
    Bot,
    Revision,
    Decision,
}

pub(crate) fn engine_kind_from_executor(raw: &str) -> WorkerDeliveryEngineKind {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("codex") {
        WorkerDeliveryEngineKind::Codex
    } else if lower.contains("claude") {
        WorkerDeliveryEngineKind::ClaudeCode
    } else if lower.contains("acp") {
        WorkerDeliveryEngineKind::Acp
    } else {
        WorkerDeliveryEngineKind::Peer
    }
}

pub(crate) fn engine_delivery_hint(engine: WorkerDeliveryEngineKind, zh: bool) -> &'static str {
    match (engine, zh) {
        (WorkerDeliveryEngineKind::Peer, true) => "回合边界注入 · 原地续聊",
        (WorkerDeliveryEngineKind::Peer, false) => "Boundary steer · In-place resume",
        (WorkerDeliveryEngineKind::Codex, true) => "支持实时插话 · 原地续聊",
        (WorkerDeliveryEngineKind::Codex, false) => "Live steer · In-place resume",
        (WorkerDeliveryEngineKind::ClaudeCode, true) => "本轮完成后自动续发",
        (WorkerDeliveryEngineKind::ClaudeCode, false) => "Auto-resume after current turn",
        (WorkerDeliveryEngineKind::Acp, true) => "本轮完成后自动续发",
        (WorkerDeliveryEngineKind::Acp, false) => "Auto-resume after current turn",
    }
}
#[derive(Clone, PartialEq, Default)]
pub(crate) struct Draft {
    #[cfg(feature = "local-acceptance")]
    pub observed: Option<Arc<worker::bound::Observed>>,
    pub instance: u64,
    pub revision: u64,
    pub originals: Vec<Arc<WorkerInput>>,
    pub mode: Mode,
    pub text: String,
    pub files: Arc<Vec<crate::rpc::ComposerAttachmentPayload>>,
    pub expanded: bool,
    pub pending: bool,
    pub op: String,
    pub status: String,
}
impl Draft {
    pub fn edit(&mut self, text: String) {
        if self.text != text {
            self.text = text;
            self.changed();
        }
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.pending = false;
        self.op.clear();
        self.status.clear();
    }

    pub(crate) fn empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty()
    }

    pub fn build_request(
        &self,
        ws: &str,
        mid: &str,
        revision: u64,
        card: &Value,
    ) -> Option<(&'static str, Value)> {
        let text = self.text.trim();
        if !self.files.is_empty() || text.is_empty() || self.op.is_empty() {
            return None;
        }
        Some(match self.mode {
            Mode::Worker => return None,
            Mode::Bot => (
                "project.bot.submitInput",
                json!({"workspaceId":ws,"matterId":mid,"expectedVersion":(revision>0).then_some(revision),"inputId":self.op,"surface":"desktop","text":text}),
            ),
            Mode::Note => (
                "project.matter.comment",
                json!({"workspaceId":ws,"matterId":mid,"operationId":self.op,"version":1,"body":text}),
            ),
            Mode::Revision => (
                "project.matter.request_revision",
                json!({"workspaceId":ws,"matterId":mid,"operationId":self.op,"version":1,"expectedRevision":revision,"body":text,"mustFix":text.lines().map(str::trim).filter(|s|!s.is_empty()).collect::<Vec<_>>()}),
            ),
            Mode::Decision => (
                "project.session.submit_coordination_decision",
                json!({"workspaceId":ws,"requestId":card["requestId"].as_str()?,"expectedRevision":card["revision"].as_u64()?,"actionKind":"answer","actorRef":"user:desktop","inputId":self.op,"freeText":text}),
            ),
        })
    }
}
pub(crate) enum WorkerReply {
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    Reserved(Box<peer_contract::delivery_receipt::ContinuationReceipt>),
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    NotReserved(worker::Refusal),
    Unsupported,
    Unknown,
    Queued(u32),
    #[cfg(feature = "local-acceptance")]
    Acquired(u32),
}

impl WorkerReply {
    pub(crate) fn recorded(&self) -> bool {
        match self {
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            Self::Reserved(_) => true,
            #[cfg(feature = "local-acceptance")]
            Self::Acquired(_) => true,
            _ => false,
        }
    }

    pub(crate) fn label(&self, zh: bool) -> String {
        match self {
            #[cfg(feature = "local-acceptance")]
            Self::Acquired(n) => Self::Queued(*n).label(zh),
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            Self::Reserved(_) => if zh {
                "续派已受理。"
            } else {
                "Follow-up accepted."
            }
            .into(),
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            Self::NotReserved(reason) => reason.label(zh).into(),
            Self::Unsupported => super::send_check::unsupported(zh).into(),
            Self::Unknown => super::send_check::unknown(zh).into(),
            Self::Queued(n) if zh => format!("当时有 {n} 条在排队。"),
            Self::Queued(1) => "There was 1 message in the queue then.".into(),
            Self::Queued(n) => format!("There were {n} messages in the queue then."),
        }
    }
}

impl RuntimeBridge {
    pub(crate) fn supports_bound_submission(&self) -> bool {
        self.read_client.get().is_some_and(|(rpc, _)| rpc.supports_scoped_input())
    }

    #[cfg(not(feature = "local-acceptance"))]
    pub(crate) async fn worker_direct_submit(
        self: &Arc<Self>,
        original: Arc<WorkerInput>,
    ) -> WorkerReply {
        // The legacy text entry has no authenticated whole-image operation.
        // Never fall back to a text-only write or send photos on that wire.
        if !original.request.attachments.is_empty() || !original.current(self) {
            return WorkerReply::Unsupported;
        }
        let req = &original.request;
        #[cfg(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        ))]
        if original.is_continuation() {
            return self.submit_continuation(original).await;
        }
        let result = self.worker_delivery_send_rpc(original.clone()).await;
        if !original.current(self) {
            return WorkerReply::Unknown;
        }
        let resp: WorkerSendResponse = match result {
            Ok(r)
                if r.delivery_id == req.operation_id
                    && r.target_id == req.target_id
                    && r.target_kind == req.target_kind
                    && Some(r.target_epoch) == req.expected_epoch
                    && r.ok
                    && !r.deduped
                    && r.error_code.is_none()
                    && matches!(
                        r.outcome,
                        WorkerDeliveryOutcomeKind::QueuedForNextTurn
                            | WorkerDeliveryOutcomeKind::QueuedTurnBoundary
                    )
                    && r.queued_count > 0 =>
            {
                r
            }
            Err(peer_core_rpc::LocalCoreError::Protocol { message })
                if message == "UPGRADE_REQUIRED" =>
            {
                return WorkerReply::Unsupported;
            }
            _ => return WorkerReply::Unknown,
        };
        if let Some(mid) = req.matter_id.clone() {
            self.send_worker_command(AppCommand::LoadMatterDetail {
                workspace_id: req.workspace_id.clone(),
                matter_id: mid,
            });
        }
        WorkerReply::Queued(resp.queued_count)
    }

    pub(crate) async fn matter_submit(
        &self,
        d: Draft,
        ws: String,
        mid: String,
        revision: u64,
        card: Value,
    ) -> bool {
        let Some((method, data)) = d.build_request(&ws, &mid, revision, &card) else {
            return false;
        };
        let Some((rpc, worker)) = self.read_client.get() else {
            return false;
        };
        let rpc = rpc.clone();
        let before = self.snapshot();
        let result = worker
            .spawn(async move {
                match method {
                    "project.bot.submitInput" => {
                        let req: peer_contract::conversation::BoundSubmitRequest =
                            serde_json::from_value(data).map_err(|e| {
                                peer_core_rpc::LocalCoreError::Protocol {
                                    message: e.to_string(),
                                }
                            })?;
                        if req.expected_version <= 0 {
                            return Err(peer_core_rpc::LocalCoreError::Protocol {
                                message: "MISSING_MATTER_VERSION".into(),
                            });
                        }
                        rpc.call::<peer_contract::conversation::BoundSubmit>(&req)
                            .await
                            .map(|v| serde_json::to_value(v).unwrap_or_default())
                    }
                    "project.matter.comment" => {
                        let req: peer_contract::responses::MatterCommentParams =
                            serde_json::from_value(data).map_err(|e| {
                                peer_core_rpc::LocalCoreError::Protocol {
                                    message: e.to_string(),
                                }
                            })?;
                        rpc.call::<peer_contract::registry::ProjectMatterComment>(&req)
                            .await
                            .map(|v| serde_json::to_value(v).unwrap_or_default())
                    }
                    "project.matter.request_revision" => {
                        let req: peer_contract::matter::Versioned<
                            peer_contract::matter::MatterRequestRevisionRequest,
                        > = serde_json::from_value(data).map_err(|e| {
                            peer_core_rpc::LocalCoreError::Protocol {
                                message: e.to_string(),
                            }
                        })?;
                        rpc.call::<peer_contract::registry::ProjectMatterRequestRevision>(&req)
                            .await
                            .map(|v| serde_json::to_value(v).unwrap_or_default())
                    }
                    _ => {
                        let req: peer_contract::responses::SubmitCoordinationDecisionParams =
                            serde_json::from_value(data).map_err(|e| {
                                peer_core_rpc::LocalCoreError::Protocol {
                                    message: e.to_string(),
                                }
                            })?;
                        rpc.call::<peer_contract::registry::ProjectSessionSubmitCoordinationDecision>(
                            &req,
                        )
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or_default())
                    }
                }
            })
            .await;
        if d.mode == Mode::Bot && !super::send_check::same_source(&before, &self.snapshot(), &ws) {
            return false;
        }
        let ok = result.is_ok_and(|r| {
            r.is_ok_and(|v| {
                v["ok"] == true
                    && match d.mode {
                        Mode::Bot => {
                            v["delivery"] == "queued"
                                && v["code"].is_null()
                                && v["input"]["surface"] == "desktop"
                                && v["input"]["runtimeOverride"].is_null()
                                && v["input"]["logicalConversationId"].as_str()
                                    == before.main_runtime_conversation_id(&ws).as_deref()
                                && v["input"]["attemptId"].as_str().is_some_and(|v| !v.is_empty())
                                && v["input"]["inputId"] == d.op
                                && v["input"]["matterId"] == mid
                                && v["input"]["workspaceId"] == ws
                                && v["input"]["text"] == d.text.trim()
                        }
                        Mode::Decision => {
                            v["receipt"]["requestId"] == card["requestId"]
                                && v["receipt"]["inputId"] == d.op
                        }
                        _ => v["matterId"] == mid,
                    }
            })
        });
        if ok {
            self.send_worker_command(AppCommand::LoadMatterDetail {
                workspace_id: ws,
                matter_id: mid,
            });
        }
        ok
    }
    pub async fn coordination(&self, args: Value) -> Option<Vec<Value>> {
        let (rpc, worker) = self.read_client.get()?;
        let rpc = rpc.clone();
        worker
            .spawn(async move {
                let mut req: peer_contract::responses::CoordinationLogParams =
                    serde_json::from_value(args).ok()?;
                let mut rows = Vec::new();
                let mut seen = std::collections::HashSet::new();
                loop {
                    let v = rpc
                        .call::<peer_contract::registry::ProjectSessionCoordinationLog>(&req)
                        .await
                        .ok()?;
                    let items = v.items?;
                    for item in items {
                        rows.push(serde_json::to_value(item).ok()?);
                    }
                    let Some(c) = v.next_cursor else {
                        break;
                    };
                    if !seen.insert(c.clone()) {
                        return None;
                    }
                    req.before_cursor = Some(c);
                }
                Some(rows)
            })
            .await
            .ok()?
    }
}
#[test]
fn bot_draft_has_no_worker_target_and_revision_has_checklist() {
    let mut d = Draft {
        mode: Mode::Bot,
        text: "a\nb".into(),
        op: "key".into(),
        ..Default::default()
    };
    let (method, p) = d.build_request("w", "m", 2, &Value::Null).unwrap();
    assert_eq!(method, "project.bot.submitInput");
    assert!(p.get("taskRefs").is_none());
    assert_eq!(p["matterId"], "m");
    assert_eq!(p["expectedVersion"], 2);
    d.mode = Mode::Revision;
    assert_eq!(
        d.build_request("w", "m", 2, &Value::Null).unwrap().1["mustFix"],
        json!(["a", "b"])
    );
}

#[test]
fn bound_submit_keeps_the_matter_version_and_its_actual_reply() {
    use peer_contract::conversation::{BoundSubmitReply, BoundSubmitRequest};
    let draft = Draft { mode: Mode::Bot, text: "msg".into(), op: "in".into(), ..Default::default() };
    let (_, original) = draft.build_request("w", "m", 3, &Value::Null).unwrap();
    let typed: BoundSubmitRequest = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), original);
    let mut incomplete = original;
    incomplete.as_object_mut().unwrap().remove("expectedVersion");
    assert!(serde_json::from_value::<BoundSubmitRequest>(incomplete).is_err());
    let result = json!({"ok":true,"delivery":"queued","input":{
        "workspaceId":"w","inputId":"in","matterId":"m","logicalConversationId":"L",
        "attemptId":"a","text":"msg","surface":"desktop","runtimeOverride":null}});
    let receipt: BoundSubmitReply = serde_json::from_value(result).unwrap();
    assert_eq!(receipt.input.unwrap().matter_id, "m");
    assert_eq!(WorkerReply::Queued(2).label(true), "当时有 2 条在排队。");
    assert_eq!(WorkerReply::Queued(1).label(false), "There was 1 message in the queue then.");
    assert!(!WorkerReply::Unknown.label(true).contains("已确认送达"));
}
