//! Keep the open drawer's snapshot separate from chat runtime picks.
use super::{RuntimeBridge, RuntimeSnapshot};
use crate::rpc::PeerRpcClient;
use peer_contract::responses::{RosterPatchParams, RosterPatchResult};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RosterState {
    pub data: Value,
    pub error: Option<String>,
    pub saved: Option<String>,
    pub failed: Option<String>,
    pub unconfirmed: bool,
    read_order: u64,
    pub receipts: Vec<Value>,
    pub changed: Option<(String, u64)>,
}
impl RosterState {
    fn merge(&mut self, data: Value, order: u64) -> bool {
        // Revision orders persisted edits. For two probes of the same revision,
        // only the later request can replace an already applied observation.
        let same = data["registrationId"] == self.data["registrationId"];
        let rev = data["revision"].as_u64();
        let previous = self.data["revision"].as_u64();
        if (same && rev < previous) || ((!same || rev == previous) && order < self.read_order) {
            return false;
        }
        if data["registrationId"] != self.data["registrationId"] {
            *self = Self::default();
        }
        self.read_order = self.read_order.max(order);
        if rev != previous {
            self.changed = None;
        }
        self.data = data;
        self.unconfirmed = false;
        true
    }
    pub(crate) fn committed(&mut self, r: &Value) {
        if r["ok"] != true
            || r["changed"] != true
            || r["replayed"] != false
            || r["workspaceId"] != self.data["workspaceId"]
            || r["registrationId"] != self.data["registrationId"]
        {
            return;
        }
        let Some(rev) = r["rosterRevision"].as_u64() else {
            return;
        };
        if self.data["revision"]
            .as_u64()
            .is_none_or(|current| current < rev)
        {
            return;
        }
        if self.data["revision"].as_u64() == Some(rev)
            && let Some(id) = r["profileId"].as_str()
        {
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
pub(super) fn event_receipt(params: Value) -> Option<Value> {
    use peer_contract::registry::{PROJECT_BOT_CHANGED, ProjectBotChanged};
    let e = peer_contract::decode_notification::<ProjectBotChanged>(PROJECT_BOT_CHANGED, params)
        .ok()?;
    let r = e.roster_receipt?;
    if e.change_kind.as_deref() != Some("subagent_roster")
        || e.workspace_ids != [r.workspace_id.as_str()]
        || e.registration_id.as_ref() != Some(&r.registration_id)
        || e.operation_id.as_ref() != Some(&r.operation_id)
        || e.roster_revision != Some(r.roster_revision)
        || !r.ok
        || !r.changed
        || r.replayed
    {
        return None;
    }
    serde_json::to_value(r).ok()
}

fn registration(s: &RuntimeSnapshot, ws: &str) -> Option<(String, String)> {
    s.bots.iter().find(|b| b.workspace_id == ws).map(|b| {
        (
            b.bot_id.clone(),
            b.profile.registration_id.clone().unwrap_or_default(),
        )
    })
}

pub(super) fn reconcile(s: &mut RuntimeSnapshot, previous: &RuntimeSnapshot) {
    if s.subagent_rosters.is_empty() {
        return;
    }
    let disconnected = !s.connected && previous.connected
        || s.generation != previous.generation
        || s.runtime_directory.revision != previous.runtime_directory.revision;
    if !disconnected
        && s.bots.len() == previous.bots.len()
        && s.bots.iter().zip(&previous.bots).all(|(b, old)| {
            b.workspace_id == old.workspace_id
                && b.bot_id == old.bot_id
                && b.profile.registration_id == old.profile.registration_id
        })
    {
        return;
    }
    let bots = &s.bots;
    s.subagent_rosters.retain(|ws, state| {
        let Some(bot) = bots.iter().find(|bot| bot.workspace_id == *ws) else {
            return false;
        };
        let current = bot.profile.registration_id.as_deref().unwrap_or_default();
        if previous
            .bots
            .iter()
            .find(|b| b.workspace_id == *ws)
            .is_some_and(|b| b.bot_id != bot.bot_id)
            || !current.is_empty()
                && state.data["registrationId"]
                    .as_str()
                    .is_some_and(|old| old != current)
        {
            return false;
        }
        if disconnected {
            state.unconfirmed = true;
            state.error = Some("连接已变化，请重新读取点名册。".into());
        }
        true
    });
}

pub(crate) async fn load(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    ws: &str,
    patch: Option<Value>,
    event: Option<&Value>,
) {
    let Some((generation, directory, owner)) = bridge.snapshot.lock().ok().and_then(|s| {
        registration(&s, ws).map(|owner| (s.generation, s.runtime_directory.revision, owner))
    }) else {
        return;
    };
    let mut receipt = event.cloned();
    let mut error = None;
    let mut saved = None;
    let operation = patch
        .as_ref()
        .and_then(|p| p["operationId"].as_str())
        .map(str::to_owned);
    if let Some(body) = patch {
        match serde_json::from_value::<RosterPatchParams>(body) {
            Ok(req)
                if req.workspace_id == ws
                    && (owner.1.is_empty() || req.registration_id == owner.1) =>
            {
                match rpc.patch_bot_roster(&req).await {
                    Ok(RosterPatchResult::Committed(r)) => {
                        saved = Some(r.operation_id.clone());
                        receipt = serde_json::to_value(r).ok();
                    }
                    Ok(RosterPatchResult::Rejected { code, .. }) => {
                        error = Some(
                            match code.as_str() {
                                "ROSTER_REVISION_CONFLICT" | "REGISTRATION_CONFLICT" => {
                                    "配置已更新。请核对新值后再保存。"
                                }
                                "ROSTER_MODEL_INVALID" => "该模型或思考力度不可用，请重新选择。",
                                "INVALID_INPUT" | "ROSTER_INVALID" => {
                                    "请检查标识、名称和描述。每个 Bot 最多添加 24 项。"
                                }
                                _ => "未保存，请检查执行引擎和访问权限。",
                            }
                            .to_owned(),
                        );
                    }
                    Err(_) => error = Some("保存结果未知，请刷新核对。".into()),
                }
            }
            _ => error = Some("请重新读取点名册，核对配置后再保存。".into()),
        }
    }
    static NEXT_READ: AtomicU64 = AtomicU64::new(1);
    let order = NEXT_READ.fetch_add(1, Ordering::Relaxed);
    let data = rpc
        .bot_roster(ws)
        .await
        .ok()
        .filter(|v| owner.1.is_empty() || v.registration_id.as_ref() == Some(&owner.1))
        .and_then(|v| serde_json::to_value(v).ok());
    bridge.update_snapshot(|s| {
        if generation != s.generation
            || !s.connected
            || registration(s, ws).as_ref() != Some(&owner)
        {
            return;
        }
        let state = s.subagent_rosters.entry(ws.into()).or_default();
        let applied = match data {
            Some(data) => state.merge(data, order),
            None if order >= state.read_order => {
                state.read_order = order;
                state.unconfirmed = true;
                error.get_or_insert_with(|| "无法读取点名册，请重试。".into());
                true
            }
            None => false,
        };
        // A directory change invalidates the availability observation, not
        // the committed edit or the chat receipt for this registration.
        if applied && directory != s.runtime_directory.revision {
            state.unconfirmed = true;
            error.get_or_insert_with(|| "引擎配置已更新，请重新读取点名册。".into());
        }
        if let Some(r) = receipt.filter(|r| r["workspaceId"] == ws) {
            state.committed(&r);
        }
        if let Some(op) = operation {
            if saved.is_some() {
                state.saved = saved;
                state.failed = None;
            } else {
                state.failed = Some(op);
            }
        }
        if applied || error.is_some() {
            state.error = error;
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn probe_order_and_event_identity_are_independent_of_profile_revision() {
        let mut s = RosterState::default();
        let data = json!({"workspaceId":"w","registrationId":"a","revision":2,"items":[{"available":false}]});
        assert!(s.merge(data.clone(), 4));
        let mut old = data.clone();
        old["items"][0]["available"] = json!(true);
        assert!(!s.merge(old, 3));
        assert_eq!(s.data, data);
        let mut e = json!({"workspaceIds":["w"],"registrationId":"a","operationId":"o","rosterRevision":2,
            "changeKind":"subagent_roster","rosterReceipt":{"ok":true,"workspaceId":"w","registrationId":"a",
            "operationId":"o","rosterRevision":2,"profileId":"worker","action":"add","changed":true,
            "replayed":false,"allowChatRosterEdit":true,"inputId":"input"}});
        s.committed(&event_receipt(e.clone()).unwrap());
        assert_eq!(s.changed, Some(("worker".into(), 2)));
        for k in [
            "registrationId",
            "workspaceIds",
            "operationId",
            "rosterRevision",
        ] {
            let mut wrong = e.clone();
            wrong[k] = Value::Null;
            assert!(event_receipt(wrong).is_none());
        }
        e["rosterReceipt"]["replayed"] = json!(true);
        assert!(event_receipt(e).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn frozen_roster_scene_publishes_without_a_late_core_event() {
        let bridge = RuntimeBridge::new_isolated();
        bridge.set_embedded_capture(true);
        let before = bridge.snapshot_version();
        let mut scene = bridge.snapshot();
        scene
            .subagent_rosters
            .entry("fixture".into())
            .or_default()
            .data = json!({"revision":2});
        bridge.install_capture_scene(scene);
        assert!(bridge.snapshot_version() > before);
        assert_eq!(
            bridge.presentation_snapshot().subagent_rosters["fixture"].data["revision"],
            2
        );
        assert!(bridge.snapshot().subagent_rosters.is_empty());
    }

    #[test]
    fn disconnect_invalidates_availability_and_replacement_drops_receipts() {
        let mut s = RuntimeSnapshot {
            connected: true,
            ..Default::default()
        };
        let mut bot = crate::rpc::BotListItem {
            workspace_id: "w".into(),
            ..Default::default()
        };
        bot.profile.registration_id = Some("old".into());
        s.bots.push(bot);
        s.subagent_rosters.entry("w".into()).or_default().data =
            json!({"registrationId":"old","revision":4});
        let before = s.clone();
        s.generation += 1;
        reconcile(&mut s, &before);
        assert!(s.subagent_rosters["w"].unconfirmed);
        s.bots[0].profile.registration_id = Some("new".into());
        reconcile(&mut s, &before);
        assert!(s.subagent_rosters.is_empty());
    }

    #[test]
    fn revisions_and_receipts_are_scoped_to_registration() {
        let mut s = RosterState::default();
        s.merge(json!({"registrationId":"a","revision":2}), 1);
        s.merge(json!({"registrationId":"a","revision":1}), 2);
        assert_eq!(s.data["revision"], 2);
        let r = json!({"registrationId":"a","ok":true,"rosterRevision":2,"changed":true,"replayed":false,"inputId":"u","operationId":"o"});
        s.committed(&r);
        s.committed(&r);
        assert_eq!(s.receipts.len(), 1);
        s.merge(json!({"registrationId":"b","revision":0}), 3);
        s.committed(&r);
        assert!(s.receipts.is_empty());
    }
}
