//! Matter & sub-Worker composer input state:
//! - `Mode::Worker`: direct follow-up / queue delivery to the current sub-Worker
//!   (`worker.delivery.send`, preserves frozen read-only/write contract & notifies lead Bot).
//! - `Mode::Bot`: queued for the hosting Bot's main chat (`project.bot.submitInput`).
//! - `Mode::Note` / `Mode::Revision` / `Mode::Decision`: Matter comment, revision, or gate answer.
use super::{AppCommand, RuntimeBridge};
use peer_contract::worker_delivery::{
    WorkerDeliveryEngineKind, WorkerDeliveryIntent, WorkerDeliveryOutcomeKind,
    WorkerDeliveryTargetKind, WorkerSendRequest, WorkerSendResponse,
};
use serde_json::{Value, json};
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
    pub mode: Mode,
    pub text: String,
    pub expanded: bool,
    pub pending: bool,
    pub op: String,
    pub status: String,
}
impl Draft {
    pub fn edit(&mut self, text: String) {
        if self.text != text {
            self.text = text;
            self.op.clear();
            self.status.clear();
        }
    }
    pub fn build_request(
        &self,
        ws: &str,
        mid: &str,
        revision: u64,
        card: &Value,
    ) -> Option<(&'static str, Value)> {
        let text = self.text.trim();
        if text.is_empty() || self.op.is_empty() {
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
impl RuntimeBridge {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn worker_direct_submit(
        &self,
        ws: String,
        target_kind: WorkerDeliveryTargetKind,
        target_id: String,
        matter_id: Option<String>,
        operation_id: String,
        text: String,
        expected_epoch: Option<u64>,
    ) -> Option<WorkerSendResponse> {
        let req = WorkerSendRequest {
            workspace_id: ws.clone(),
            target_kind,
            target_id,
            matter_id: matter_id.clone(),
            operation_id,
            text,
            intent: Some(WorkerDeliveryIntent::Followup),
            attachments: Vec::new(),
            expected_epoch,
            ack_unknown_risk: None,
            interrupt_current: None,
        };
        let resp = self.worker_delivery_send_rpc(req).await;
        if resp.as_ref().is_some_and(|r| r.ok)
            && let Some(mid) = matter_id
        {
            self.send_worker_command(AppCommand::LoadMatterDetail {
                workspace_id: ws,
                matter_id: mid,
            });
        }
        resp
    }

    pub(crate) fn format_worker_send_status(resp: &WorkerSendResponse) -> String {
        if !resp.ok {
            return match resp.outcome {
                WorkerDeliveryOutcomeKind::SessionSuperseded => {
                    "该线程已交棒至后续执行，草稿已保留".into()
                }
                WorkerDeliveryOutcomeKind::EffectUnknownRequiresAck => {
                    "上轮写操作结果未知，请确认风险后再续跑".into()
                }
                _ => "提交未确认，草稿已保留".into(),
            };
        }
        match resp.outcome {
            WorkerDeliveryOutcomeKind::SteeredLive => "已实时注入当前回合".into(),
            WorkerDeliveryOutcomeKind::QueuedTurnBoundary => "已入队 · 下一工具边界生效".into(),
            WorkerDeliveryOutcomeKind::QueuedForNextTurn => "已加入排队 · 本轮完成后发送".into(),
            WorkerDeliveryOutcomeKind::ResumedInPlace => {
                format!("已原地续聊 · 第 {} 轮", resp.target_epoch.saturating_add(1))
            }
            WorkerDeliveryOutcomeKind::ContinuedWithContextHandoff => {
                format!("已摘要续跑 · 第 {} 轮", resp.target_epoch.saturating_add(1))
            }
            WorkerDeliveryOutcomeKind::Deduped => "已确认送达".into(),
            _ => "已提交".into(),
        }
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
        let result = worker
            .spawn(async move {
                match method {
                    "project.bot.submitInput" => {
                        let req: peer_contract::conversation::SubmitInputRequest =
                            serde_json::from_value(data).map_err(|e| {
                                peer_core_rpc::LocalCoreError::Protocol {
                                    message: e.to_string(),
                                }
                            })?;
                        rpc.call::<peer_contract::registry::ProjectBotSubmitInput>(&req)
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
        let ok = result.is_ok_and(|r| {
            r.is_ok_and(|v| {
                v["ok"] == true
                    && match d.mode {
                        Mode::Bot => {
                            v["delivery"] == "queued"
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
