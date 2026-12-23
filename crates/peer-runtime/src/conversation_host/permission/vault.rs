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
    pub(in crate::conversation_host) fn browser_owner_id(&self) -> Result<String, HostError> {
        match self.access.bot_principal()? {
            Some(bot) => Ok(bot.workspace_id),
            None => {
                vault_rules::browser::classic_owner(&self.workspace, &self.identity.conversation_id)
                    .map_err(|_| HostError("browser_owner_unavailable"))
            }
        }
    }

    pub(super) fn browser_target_kind(
        &self,
        owner: &str,
        args: &Value,
    ) -> Option<peer_browser::TargetKind> {
        crate::providers::browser::bound_target_kind(
            &self.home,
            peer_browser::managed::Owner {
                bot: owner.to_owned(),
                conversation: self.identity.conversation_id.clone(),
                target_key: args["targetKey"].as_str().unwrap_or("page").to_owned(),
            },
            args["profileId"].as_str()?,
        )
    }

    fn vault_target(
        &self,
        workspace: &str,
        capability: &str,
        args: &Value,
    ) -> Option<vault_rules::ObservedRuleTarget> {
        if let Some(cap) = peer_protocol::browser::BrowserCapability::from_id(capability) {
            let mut target = vault_rules::observe_browser_target(
                cap,
                args,
                self.browser_target_kind(workspace, args)?,
            )?;
            if vault_rules::browser::is_classic_owner(workspace) {
                target.persistent_eligible = false;
            }
            return Some(target);
        }
        if vault_rules::ordinary_write(capability) {
            let raw = args["path"].as_str()?;
            let path = crate::providers::local_access::literal(&self.workspace, raw).ok()?;
            if !Path::new(raw).is_absolute()
                || path.starts_with(&self.workspace)
                || crate::providers::local_access::private(&path, &self.home)
            {
                return None;
            }
            let scope = vault_rules::external_directory(
                &self.home,
                workspace,
                &self.workspace,
                path.parent()?,
            )?;
            return Some(vault_rules::ObservedRuleTarget {
                scope,
                persistent_eligible: true,
            });
        }
        let root = if capability == vault_rules::TASK_COMMIT_CAPABILITY {
            self.providers.write_scope()?.task_repository.as_deref()?
        } else {
            &self.workspace
        };
        let read = args["path"].as_str().map(Path::new);
        vault_rules::observe_target(&self.home, workspace, root, capability, args, read)
    }

    pub(super) fn bind_vault(
        &self,
        capability: &str,
        args: &Value,
    ) -> Result<Option<VaultBinding>, HostError> {
        if capability != vault_rules::TASK_COMMIT_CAPABILITY
            && !vault_rules::persistent_capability(capability)
            && !vault_rules::ordinary_write(capability)
            && peer_protocol::browser::BrowserCapability::from_id(capability).is_none()
        {
            return Ok(None);
        }
        let workspace = if peer_protocol::browser::BrowserCapability::from_id(capability).is_some()
        {
            self.browser_owner_id()?
        } else if let Some(bot) = self.access.bot_principal()? {
            bot.workspace_id
        } else {
            return Ok(None);
        };
        let Some(target) = self.vault_target(&workspace, capability, args) else {
            if capability == vault_rules::TASK_COMMIT_CAPABILITY {
                return Err(HostError("worktree_identity_mismatch"));
            }
            return Ok(None);
        };
        let rule = if vault_rules::browser::is_classic_owner(&workspace) {
            None
        } else {
            PolicyStore::new(&self.home)
                .match_vault_rule(&workspace, capability, &target.scope)
                .map_err(|error| HostError(error.code()))?
        };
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
        if vault_rules::browser::is_classic_owner(&binding.workspace) {
            return (self.browser_owner_id()? == binding.workspace)
                .then_some(())
                .ok_or_else(unavailable);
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
