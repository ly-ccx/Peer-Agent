use super::*;
use peer_protocol::vault::{VaultApprovalRule, VaultRuleDecision, VaultScopeConstraint};
use peer_store::{PolicyStore, vault_rules};
use std::path::Path;

#[derive(Clone)]
pub(super) struct VaultBinding {
    workspace: String,
    pub(super) target: VaultScopeConstraint,
    persistent_eligible: bool,
    pub(super) rule: Option<VaultApprovalRule>,
}

impl VaultBinding {
    pub(super) fn decision(&self) -> Option<VaultRuleDecision> {
        self.rule.as_ref().map(|rule| match rule.decision {
            VaultRuleDecision::AllowAlways if !self.persistent_eligible => {
                VaultRuleDecision::AskFirst
            }
            decision => decision,
        })
    }
}

impl Host<'_> {
    fn vault_target(
        &self,
        workspace: &str,
        capability: &str,
        args: &Value,
    ) -> Option<vault_rules::ObservedRuleTarget> {
        let read = args["path"].as_str().map(Path::new);
        vault_rules::observe_target(
            &self.home,
            workspace,
            &self.workspace,
            capability,
            args,
            read,
        )
    }

    pub(super) fn bind_vault(
        &self,
        capability: &str,
        args: &Value,
    ) -> Result<Option<VaultBinding>, HostError> {
        if !vault_rules::persistent_capability(capability)
            && peer_protocol::browser::BrowserCapability::from_id(capability).is_none()
        {
            return Ok(None);
        }
        let Some(principal) = self.access.bot_principal()? else {
            return Ok(None);
        };
        let workspace = principal.workspace_id;
        let Some(target) = self.vault_target(&workspace, capability, args) else {
            return Ok(None);
        };
        let rule = PolicyStore::new(&self.home)
            .match_vault_rule(&workspace, capability, &target.scope)
            .map_err(|error| HostError(error.code()))?;
        Ok(Some(VaultBinding {
            workspace,
            target: target.scope,
            persistent_eligible: target.persistent_eligible,
            rule,
        }))
    }

    pub(super) fn validate_vault(
        &self,
        binding: &VaultBinding,
        capability: &str,
        args: &Value,
    ) -> Result<(), HostError> {
        let unavailable = || HostError("permission_policy_changed");
        if self
            .vault_target(&binding.workspace, capability, args)
            .is_none_or(|observed| {
                observed.scope != binding.target
                    || observed.persistent_eligible != binding.persistent_eligible
            })
        {
            return Err(unavailable());
        }
        let existing = PolicyStore::new(&self.home)
            .match_vault_rule(&binding.workspace, capability, &binding.target)
            .map_err(|_| unavailable())?;
        let stamp = |rule: &VaultApprovalRule| (rule.id.clone(), rule.revision);
        if existing.as_ref().map(stamp) != binding.rule.as_ref().map(stamp) {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(super) fn record_vault_binding(
        &self,
        binding: &VaultBinding,
        capability: &str,
        call: &str,
    ) -> Result<(), HostError> {
        if let Some(rule) = &binding.rule
            && (binding.persistent_eligible || rule.decision != VaultRuleDecision::AllowAlways)
        {
            PolicyStore::new(&self.home)
                .record_vault_match(
                    &binding.workspace,
                    capability,
                    &binding.target,
                    rule,
                    call,
                    &now(),
                )
                .map_err(|error| HostError(error.code()))?;
        }
        Ok(())
    }

    pub(super) fn suggested_vault_scope(
        &self,
        binding: Option<&VaultBinding>,
    ) -> Option<VaultScopeConstraint> {
        let binding = binding?;
        (binding.persistent_eligible
            && !self.direct_remote
            && self.surface == ExecutionSurface::DirectTurn
            && self.direct_reissue.is_none()
            && binding.decision() != Some(VaultRuleDecision::AskFirst))
        .then(|| binding.target.clone())
    }
}
