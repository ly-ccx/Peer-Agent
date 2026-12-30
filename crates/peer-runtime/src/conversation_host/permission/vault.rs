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
    ) -> Result<Option<vault_rules::ObservedRuleTarget>, HostError> {
        if let Some(cap) = peer_protocol::browser::BrowserCapability::from_id(capability) {
            let Some(kind) = self.browser_target_kind(workspace, args) else {
                return Ok(None);
            };
            let Some(mut target) = vault_rules::observe_browser_target(cap, args, kind) else {
                return Ok(None);
            };
            if vault_rules::browser::is_classic_owner(workspace) {
                target.persistent_eligible = false;
            }
            return Ok(Some(target));
        }
        if vault_rules::ordinary_write(capability) {
            return external_write_target(&self.home, &self.workspace, workspace, args);
        }
        let root = if capability == vault_rules::TASK_COMMIT_CAPABILITY {
            let Some(root) = self
                .providers
                .write_scope()
                .and_then(|scope| scope.task_repository.as_deref())
            else {
                return Ok(None);
            };
            root
        } else {
            &self.workspace
        };
        let read = args["path"].as_str().map(Path::new);
        Ok(vault_rules::observe_target(
            &self.home, workspace, root, capability, args, read,
        ))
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
        let Some(target) = self.vault_target(&workspace, capability, args)? else {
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
            .map_err(|_| unavailable())?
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

fn external_write_target(
    home: &Path,
    workspace_root: &Path,
    workspace: &str,
    args: &Value,
) -> Result<Option<vault_rules::ObservedRuleTarget>, HostError> {
    let Some(raw) = args["path"].as_str() else {
        return Ok(None);
    };
    let Ok(path) = crate::providers::local_access::literal(workspace_root, raw) else {
        return Ok(None);
    };
    if !Path::new(raw).is_absolute()
        || path.starts_with(workspace_root)
        || crate::providers::local_access::private(&path, home)
    {
        return Ok(None);
    }
    let Some(parent) = path.parent() else {
        return Ok(None);
    };
    let Some(scope) = vault_rules::external_directory(home, workspace, workspace_root, parent)
        .map_err(|error| HostError(error.code()))?
    else {
        return Ok(None);
    };
    Ok(Some(vault_rules::ObservedRuleTarget {
        scope,
        persistent_eligible: true,
    }))
}

#[cfg(test)]
mod stage2_tests {
    use super::*;
    use peer_protocol::vault::{VaultBotScope, VaultRuleDraft};

    #[test]
    fn stage2_external_write_target_fails_closed_on_policy_busy_and_preserves_deny() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let ws_root = root.path().join("workspace");
        let ext_dir = root.path().join("external");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws_root).unwrap();
        std::fs::create_dir_all(&ext_dir).unwrap();
        let ws_root = std::fs::canonicalize(&ws_root).unwrap();
        let ext_dir = std::fs::canonicalize(&ext_dir).unwrap();
        let ws_file = ws_root.join("inside.txt");
        std::fs::write(&ws_file, "ok").unwrap();
        let ext_file = ext_dir.join("outside.txt");

        let ws = "ws-ext";
        let prof_dir = home.join("projects").join(ws);
        std::fs::create_dir_all(&prof_dir).unwrap();
        std::fs::write(
            prof_dir.join("profile.json"),
            json!({
                "workspaceId": ws,
                "displayName": "Ext",
                "agentConversationId": "conv-1",
                "avatar": {}
            })
            .to_string(),
        )
        .unwrap();
        let store = PolicyStore::new(&home);
        let at = "2026-12-26T00:00:00Z";
        store
            .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, at, None)
            .unwrap();
        store.read_or_register(ws, at).unwrap();

        // Seed an existing Deny rule inside workspace to confirm Deny matching stays intact.
        let deny_scope = VaultScopeConstraint::ExactPath {
            path: ws_file.to_string_lossy().into_owned(),
        };
        store
            .upsert_vault_rule(
                peer_protocol::vault::UpsertVaultRule {
                    operation_id: "op-deny-1".into(),
                    expected_revision: None,
                    rule: VaultRuleDraft {
                        id: None,
                        bot_scope: VaultBotScope::Bot { bot_id: ws.into() },
                        capability: "local.file.read".into(),
                        scope_constraint: deny_scope.clone(),
                        decision: VaultRuleDecision::Deny,
                    },
                },
                Some(&ws_root),
                at,
            )
            .unwrap();
        assert_eq!(
            store
                .match_vault_rule(ws, "local.file.read", &deny_scope)
                .unwrap()
                .map(|r| r.decision),
            Some(VaultRuleDecision::Deny)
        );

        // 1. In-workspace write -> Ok(None) (unrelated normal control, never calls external_directory).
        assert!(
            external_write_target(
                &home,
                &ws_root,
                ws,
                &json!({"path": ws_file.to_string_lossy()})
            )
            .unwrap()
            .is_none()
        );

        // 2. External write while policy DB is busy -> MUST fail closed (Err(STORE_LOCK_BUSY)), never Ok(None).
        peer_store::shrink_policy_reader_memory();
        {
            let lock_conn =
                rusqlite::Connection::open(home.join("project-runtime/bot-access.sqlite")).unwrap();
            lock_conn
                .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")
                .unwrap();

            let err = external_write_target(
                &home,
                &ws_root,
                ws,
                &json!({"path": ext_file.to_string_lossy()}),
            )
            .err()
            .expect("policy observation failure must fail closed");
            assert_eq!(err.0, "STORE_LOCK_BUSY");

            // The joint observation of bot authority and Vault must fail closed.
            // A busy policy DB can neither authorize nor yield a false rule miss.
            assert_eq!(
                store
                    .match_vault_rule(ws, "local.file.read", &deny_scope)
                    .unwrap_err()
                    .code(),
                "STORE_LOCK_BUSY"
            );
            lock_conn.execute_batch("ROLLBACK;").unwrap();
        }
        // Releasing the lock restores the exact pre-existing decision.
        assert_eq!(
            store
                .match_vault_rule(ws, "local.file.read", &deny_scope)
                .unwrap()
                .map(|r| r.decision),
            Some(VaultRuleDecision::Deny)
        );

        // 3. Unlocked genuine inapplicable (/tmp path) -> Ok(None).
        assert!(
            external_write_target(
                &home,
                &ws_root,
                ws,
                &json!({"path": ext_file.to_string_lossy()})
            )
            .unwrap()
            .is_none()
        );
    }
}
