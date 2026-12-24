//! Keep the open drawer's snapshot separate from chat runtime picks.
use super::{RuntimeBridge, RuntimeSnapshot};
use crate::rpc::PeerRpcClient;
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RosterState {
    pub data: Value,
    pub error: Option<String>,
    pub saved: Option<String>,
    pub receipts: Vec<Value>,
    pub changed: Option<(String, u64)>,
}
impl RosterState {
    fn merge(&mut self, data: Value) {
        if data["registrationId"] != self.data["registrationId"] {
            *self = Self::default();
        }
        if data["revision"].as_u64() >= self.data["revision"].as_u64() {
            self.data = data;
        }
    }
    pub(crate) fn committed(&mut self, r: &Value) {
        if r["ok"] != true
            || r["changed"] != true
            || r["replayed"] != false
            || r["registrationId"] != self.data["registrationId"]
        {
            return;
        }
        let Some(rev) = r["rosterRevision"].as_u64() else {
            return;
        };
        if rev < self.data["revision"].as_u64().unwrap_or_default() {
            return;
        }
        if let Some(id) = r["profileId"].as_str() {
            self.changed = Some((id.to_owned(), rev));
        }
        if r["inputId"].as_str().is_some_and(|id| !id.is_empty())
            && !self
                .receipts
                .iter()
                .any(|v| v["operationId"] == r["operationId"])
        {
            self.receipts.push(r.clone());
            if self.receipts.len() > 32 {
                self.receipts.remove(0);
            }
        }
    }
}
pub(super) async fn load(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    ws: &str,
    patch: Option<Value>,
    event: Option<&Value>,
) {
    let mut receipt = event.cloned();
    let mut error = None;
    let mut saved = None;
    if let Some(body) = patch {
        let typed: Result<peer_contract::responses::RosterPatchParams, _> =
            serde_json::from_value(body);
        match typed {
            Ok(req) => match rpc
                .call::<peer_contract::registry::ProjectBotRosterPatch>(&req)
                .await
            {
                Ok(r) if r.ok => {
                    saved = r.operation_id.clone();
                    receipt = serde_json::to_value(r).ok();
                }
                Ok(v) => {
                    error = Some(
                        match v.code.as_deref() {
                            Some("ROSTER_REVISION_CONFLICT" | "REGISTRATION_CONFLICT") => {
                                "配置已更新。请核对新值后再保存。"
                            }
                            Some("ROSTER_MODEL_INVALID") => "该模型或思考力度不可用，请重新选择。",
                            Some("INVALID_INPUT" | "ROSTER_INVALID") => {
                                "请检查标识、名称和描述。每个 Bot 最多添加 24 项。"
                            }
                            _ => "未保存，请检查执行引擎和访问权限。",
                        }
                        .to_owned(),
                    )
                }
                Err(_) => error = Some("保存结果未知，请刷新核对。".into()),
            },
            Err(_) => error = Some("请检查标识、名称和描述。每个 Bot 最多添加 24 项。".into()),
        }
    }
    let data = rpc
        .call::<peer_contract::registry::ProjectBotRosterGet>(&peer_contract::wire::Workspace {
            workspace_id: ws.to_owned(),
        })
        .await;
    bridge.update_snapshot(|s: &mut RuntimeSnapshot| {
        let state = s.subagent_rosters.entry(ws.into()).or_default();
        match data {
            Ok(v) if v.ok && v.workspace_id.as_deref() == Some(ws) => {
                if let Ok(json_v) = serde_json::to_value(v) {
                    state.merge(json_v);
                }
            }
            _ => error = Some("无法读取点名册，请重试。".into()),
        }
        if let Some(r) = receipt.filter(|r| r["workspaceId"] == ws) {
            state.committed(&r);
        }
        if saved.is_some() {
            state.saved = saved;
        }
        state.error = error;
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn revisions_and_receipts_are_scoped_to_registration() {
        let mut s = RosterState::default();
        s.merge(json!({"registrationId":"a","revision":2}));
        s.merge(json!({"registrationId":"a","revision":1}));
        assert_eq!(s.data["revision"], 2);
        let r = json!({"registrationId":"a","ok":true,"rosterRevision":2,"changed":true,"replayed":false,"inputId":"u","operationId":"o"});
        s.committed(&r);
        s.committed(&r);
        assert_eq!(s.receipts.len(), 1);
        s.merge(json!({"registrationId":"b","revision":0}));
        s.committed(&r);
        assert!(s.receipts.is_empty());
    }
}
