//! This cache only projects active Core rules for the selected Bot. Revocation
//! always sends the revision actually displayed in the drawer.
use super::*;

pub(super) async fn refresh(rpc: &PeerRpcClient, b: &RuntimeBridge, ws: &str) {
    let mut rows = Vec::new();
    let scope = json!({"kind":"bot","botId":ws});
    let mut cursor = Value::Null;
    let mut revision = None;
    for _ in 0..128 {
        let Ok(page) = rpc
            .inner()
            .request(
                "vault.rules.list",
                json!({"botScope":scope,"decision":"allow_always","cursor":cursor,"limit":100}),
            )
            .await
        else {
            return;
        };
        let Some(items) = page["items"].as_array().filter(|_| page["ok"] == true) else {
            return;
        };
        if revision
            .as_ref()
            .is_some_and(|v| *v != page["snapshotRevision"])
        {
            return;
        }
        revision = Some(page["snapshotRevision"].clone());
        for item in items {
            let target = &item["scopeConstraint"];
            if item["botScope"] != scope
                || item["capability"] != "local.file.write"
                || item["decision"] != "allow_always"
                || !item["revokedAt"].is_null()
                || target["kind"] != "external_directory_v1"
            {
                continue;
            }
            if let (Some(id), Some(revision), Some(path)) = (
                item["id"].as_str(),
                item["revision"].as_u64(),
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
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            b.update_snapshot(|s| {
                s.remembered_directories.insert(ws.to_owned(), rows);
            });
            return;
        }
    }
}
