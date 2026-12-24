//! This cache only projects active Core rules for the selected Bot. Revocation
//! always sends the revision actually displayed in the drawer.
use super::*;

pub(super) async fn refresh(rpc: &PeerRpcClient, b: &RuntimeBridge, ws: &str) {
    let mut rows = Vec::new();
    let scope = json!({"kind":"bot","botId":ws});
    let mut cursor: Option<String> = None;
    let mut revision: Option<String> = None;
    for _ in 0..128 {
        let Ok(page) = rpc
            .call::<peer_contract::registry::VaultRulesList>(
                &peer_contract::params::VaultRulesListParams {
                    bot_scope: Some(peer_contract::params::VaultBotScopeParam {
                        kind: "bot".into(),
                        bot_id: ws.to_owned(),
                    }),
                    decision: Some("allow_always".into()),
                    cursor: cursor.clone(),
                    limit: Some(100),
                },
            )
            .await
        else {
            return;
        };
        if !page.ok {
            return;
        }
        let Some(items) = page.items else {
            return;
        };
        if revision
            .as_ref()
            .is_some_and(|v| page.snapshot_revision.as_ref() != Some(v))
        {
            return;
        }
        revision.clone_from(&page.snapshot_revision);
        for item in items {
            let Ok(v) = serde_json::to_value(&item) else {
                continue;
            };
            let target = &v["scopeConstraint"];
            if v["botScope"] != scope
                || v["capability"] != "local.file.write"
                || v["decision"] != "allow_always"
                || !v["revokedAt"].is_null()
                || target["kind"] != "external_directory_v1"
            {
                continue;
            }
            if let (Some(id), Some(revision), Some(path)) = (
                v["id"].as_str(),
                v["revision"].as_u64(),
                target["path"].as_str(),
            ) {
                rows.push(VaultApprovalRuleItem {
                    rule_id: id.to_owned(),
                    scope_label: path.to_owned(),
                    workspace_id: Some(ws.to_owned()),
                    revision,
                    ..Default::default()
                });
            }
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            b.update_snapshot(|s| {
                s.remembered_directories.insert(ws.to_owned(), rows);
            });
            return;
        }
    }
}
