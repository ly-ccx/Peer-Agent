use super::*;
use peer_store::vault_rules::browser::RelatedOriginGrant;

impl Host<'_> {
    pub(super) fn validate_related_browser_origins(
        &self,
        grant: &ToolGrant,
    ) -> Result<(), HostError> {
        if grant.related_browser_origins.is_empty() {
            return Ok(());
        }
        let changed = HostError("permission_policy_changed");
        let Some(principal) = self.access.bot_principal()? else {
            return if grant
                .related_browser_origins
                .iter()
                .all(|r| r.rule.is_none())
            {
                Ok(())
            } else {
                Err(changed)
            };
        };
        let store = PolicyStore::new(&self.home);
        for related in &grant.related_browser_origins {
            let scope = VaultScopeConstraint::BrowserOrigin(related.origin.clone());
            let current = store
                .match_vault_rule(&principal.workspace_id, &grant.capability, &scope)
                .map_err(|_| changed)?;
            if current
                .as_ref()
                .is_some_and(|r| r.decision == VaultRuleDecision::Deny)
                || current.map(|r| (r.id, r.revision)) != related.rule
            {
                return Err(changed);
            }
        }
        Ok(())
    }

    pub(super) async fn authorize_related_browser_origins(
        &mut self,
        grant: &mut ToolGrant,
        operation: PermissionCall<'_>,
        risk: Option<ShellRisk>,
    ) -> Result<(), HostError> {
        if operation.args.get("relatedOrigins").is_none() {
            return Ok(());
        }
        let owner = self.browser_owner_id()?;
        let kind = self
            .browser_target_kind(&owner, operation.args)
            .ok_or(HostError("browser_target_unavailable"))?;
        let origins = crate::providers::browser::related_origins(operation.args, kind)?;
        if origins.is_empty() {
            return Ok(());
        }
        let principal = self.access.bot_principal()?;
        let store = PolicyStore::new(&self.home);
        for (origin, local_preview) in origins {
            let scope = VaultScopeConstraint::BrowserOrigin(origin.clone());
            let rule = if let Some(principal) = &principal {
                store
                    .match_vault_rule(&principal.workspace_id, operation.capability, &scope)
                    .map_err(|err| HostError(err.code()))?
            } else {
                None
            };
            let mut approval_scope = json!({"browserOrigin":origin,"localPreview":local_preview});
            if let Some(action) =
                crate::providers::browser::argument_record(operation.capability, operation.args)
                    .and_then(|review| review.get("action").cloned())
            {
                approval_scope["action"] = action;
            }
            let disposition = rule.as_ref().map(|r| r.decision);
            let persistent = disposition == Some(VaultRuleDecision::AllowAlways)
                && !operation.requires_once_approval
                && !self.direct_remote
                && self.direct_reissue.is_none();
            if let Some(rule) = &rule {
                store
                    .record_vault_match(
                        &owner,
                        operation.capability,
                        &scope,
                        rule,
                        operation.call,
                        &now(),
                    )
                    .map_err(|err| HostError(err.code()))?;
            }
            let (allowed, reason, terminal) = if disposition == Some(VaultRuleDecision::Deny) {
                (false, "vault_rule_denied", None)
            } else if persistent {
                (true, "vault_rule_allowed", None)
            } else {
                // Each supplemental one-time decision commits to both this destination
                // and the original complete action. A primary rule cannot admit it.
                let digest = peer_protocol::approval_args_digest(
                    &json!({"operation":grant.digest,"scope":approval_scope}),
                )
                .map_err(|_| HostError("permission_arguments_invalid"))?;
                self.decide(operation, &digest, &approval_scope, grant.revision, DecisionContext {
                    risk_level: risk_label(ProviderPermission::External, risk),
                    reason: "Review this additional browser origin before opening a frame or following a redirect.",
                    reason_code: "additional_browser_origin",
                    session_key: None, suggested_rule_scope: None,
                }).await?
            };
            grant.additional.push(json!({"grantId":format!("grant-{}",uuid::Uuid::new_v4()),"toolCallId":operation.call,
                "granted":allowed,"scope":approval_scope,"duration":approval_duration(allowed,reason),"decidedAt":now(),"reason":reason}));
            if !allowed {
                grant.facts["granted"] = json!(false);
                grant.facts["reason"] = json!(reason);
                grant.facts["duration"] = json!("denied");
                grant.terminal = terminal;
                return Ok(());
            }
            grant.related_browser_origins.push(RelatedOriginGrant {
                origin,
                local_preview,
                rule: rule.map(|r| (r.id, r.revision)),
            });
            self.validate_grant(grant, operation.args)?;
        }
        Ok(())
    }
}
