//! Matter-bound messages are queued for the hosting bot. Never synthesize a worker reply.
use super::{AppCommand, RuntimeBridge};
use serde_json::{Value, json};
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Mode {
    #[default]
    Note,
    Bot,
    Revision,
    Decision,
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
