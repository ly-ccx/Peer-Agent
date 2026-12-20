//! A pending local Runner owns its reply channel. Persistent decisions are
//! prepared against the same Store intent that the Runner must activate.
use super::*;
use peer_store::{ApprovalStore, PolicyStore, vault_rules::ApprovalIntent};
use serde_json::json;

impl BotShellState<'_> {
    pub(super) fn validate_review(
        &self,
        approval: &Approval,
        persistent: bool,
    ) -> Result<(), String> {
        let row = &approval.row;
        let scope = row["workspaceId"]
            .as_str()
            .ok_or("APPROVAL_SCOPE_UNAVAILABLE")?;
        let id = row["approvalId"].as_str().ok_or("APPROVAL_NOT_LIVE")?;
        let store = PolicyStore::new(&self.home);
        if self.active_workspace_id.as_deref() != Some(scope)
            || !self.host.holds_lease(scope)
            || approval.expired()
        {
            return Err("APPROVAL_NOT_LIVE".into());
        }
        let latest = ApprovalStore::new(&self.home)
            .list(Some(scope), None)
            .map_err(|e| e.code().to_owned())?
            .into_iter()
            .find(|r| r["approvalId"] == id)
            .ok_or("APPROVAL_NOT_LIVE")?;
        let policy = store
            .read_existing(scope)
            .map_err(|e| e.code().to_owned())?;
        let stamp = format!("bot:{scope}:{}:{}", policy.conversation_id, policy.revision);
        if latest != *row
            || row["state"] != "open"
            || row["policyRevision"] != stamp
            || row["deadlineAt"]
                .as_str()
                .and_then(parse_iso_ms)
                .is_none_or(|deadline| deadline <= parse_iso_ms(&now_iso()).unwrap_or_default())
        {
            return Err("APPROVAL_NOT_LIVE".into());
        }
        if persistent {
            if !approval.allows_persistent() {
                return Err("PERSISTENT_RULE_NOT_ALLOWED".into());
            }
            let operation = &approval.operation;
            let observed = serde_json::from_value(row["suggestedRuleScope"].clone())
                .map_err(|_| "INVALID_RULE_SCOPE")?;
            let root = self
                .host
                .registry()
                .get(scope)
                .map_err(|e| e.code.to_owned())?
                .ok_or("WORKSPACE_NOT_FOUND")?;
            let request = json!({"workspaceId":scope,"approvalId":id,"decision":"allow_always","expectedPolicyRevision":stamp,"operationId":operation});
            store
                .prepare_vault_approval(
                    ApprovalIntent {
                        operation_id: operation.clone(),
                        approval_id: id.into(),
                        workspace: scope.into(),
                        policy_revision: policy.revision,
                        observed,
                        override_scope: None,
                    },
                    row,
                    &request,
                    std::path::Path::new(&root.real_path),
                    &now_iso(),
                )
                .map_err(|e| e.code().to_owned())?;
        }
        Ok(())
    }
}
