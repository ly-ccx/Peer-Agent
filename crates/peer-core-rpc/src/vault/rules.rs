use super::parameters;
use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::{
    NativeProjectHost, now_iso, parse_iso_ms,
    workspace_index::{IndexPage, window},
};
use peer_protocol::vault::{
    RevokeVaultRule, UpsertVaultRule, VaultApprovalRule, VaultBotScope, VaultRuleDecision,
    VaultRuleSource, VaultScopeConstraint,
};
use peer_store::{ApprovalStore, PolicyStore, StoreError, vault_rules::RuleError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ListRules {
    bot_scope: Option<VaultBotScope>,
    decision: Option<VaultRuleDecision>,
    #[serde(default)]
    include_revoked: bool,
    #[serde(flatten)]
    page: IndexPage,
}

fn failure(error: RuleError) -> Value {
    match error {
        RuleError::Revision(revision) => {
            json!({"ok":false,"code":error.code(),"revision":revision})
        }
        _ => json!({"ok":false,"code":error.code()}),
    }
}

fn admitted(host: &NativeProjectHost, id: &str) -> bool {
    host.registry().get(id).ok().flatten().is_some()
        && host
            .profiles()
            .read(id)
            .is_some_and(|profile| profile.is_active())
}

fn image_rule(row: &Value, now_ms: i64) -> Option<VaultApprovalRule> {
    if row["kind"] != "image_read_grant"
        || row["capabilityId"] != "local.image.read"
        || row["decidedBy"] != "local_ui"
    {
        return None;
    }
    let workspace = row["workspaceId"].as_str()?;
    let grant = &row["imageReadGrant"];
    let id = row["approvalId"].as_str()?;
    let conversation = grant["conversationId"].as_str()?;
    let expires_at = grant["expiresAt"].as_i64()?;
    let path = grant["scope"]["path"].as_str()?;
    let file_identity = serde_json::from_value(grant["scope"]["fileIdentity"].clone()).ok()?;
    let policy_revision = grant["policyRevision"].as_str().map(str::to_owned);
    if grant["grantId"] != id
        || grant["workspaceId"] != workspace
        || grant["scope"]["capabilityId"] != "local.image.read"
        || grant["scope"]["action"] != "read_image_for_model"
        || !Path::new(path).is_absolute()
        || peer_store::memory_markdown::credential_kind(path).is_some()
        || peer_store::memory_markdown::legacy_memory_secret_reason(path).is_some()
    {
        return None;
    }
    let revoked = row["vaultRevokedAt"].as_str().map(str::to_owned);
    if revoked.is_none() && (row["state"] != "approved" || expires_at <= now_ms) {
        return None;
    }
    Some(VaultApprovalRule {
        id: id.to_owned(),
        bot_scope: VaultBotScope::Bot {
            bot_id: workspace.to_owned(),
        },
        capability: "local.image.read".into(),
        scope_constraint: VaultScopeConstraint::ExactPath {
            path: path.to_owned(),
        },
        decision: VaultRuleDecision::AllowAlways,
        created_at: row["decidedAt"].as_str()?.to_owned(),
        last_matched_at: None,
        match_count: 0,
        revision: row["vaultRevision"].as_u64().unwrap_or(1),
        revoked_at: revoked,
        source: VaultRuleSource::ImagePermission {
            conversation_id: conversation.to_owned(),
            expires_at,
            file_identity,
            policy_revision,
        },
    })
}

fn list(
    host: &NativeProjectHost,
    include_revoked: bool,
) -> Result<Vec<VaultApprovalRule>, RuleError> {
    let home = host.data_home();
    let mut rules = match PolicyStore::new(home).vault_rules(include_revoked) {
        Ok(rules) => rules,
        Err(RuleError::Store(StoreError::PolicyUnavailable))
            if !home.join("project-runtime/bot-access.sqlite").exists()
                && !home.join("project-runtime/vault.sqlite").exists() =>
        {
            Vec::new()
        }
        Err(error) => return Err(error),
    };
    rules.retain(|rule| match &rule.bot_scope {
        VaultBotScope::Global => true,
        VaultBotScope::Bot { bot_id } => admitted(host, bot_id),
    });
    let now = parse_iso_ms(&now_iso()).unwrap_or_default();
    let store = ApprovalStore::new(home);
    for entry in host.registry().list().map_err(|_| StoreError::ReadFailed)? {
        if !admitted(host, &entry.workspace_id) {
            continue;
        }
        rules.extend(
            store
                .list(Some(&entry.workspace_id), None)?
                .iter()
                .filter_map(|row| image_rule(row, now))
                .filter(|rule| include_revoked || rule.revoked_at.is_none()),
        );
    }
    rules.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(rules)
}

pub(super) fn summary(host: &NativeProjectHost) -> Value {
    match list(host, true) {
        Ok(rules) => {
            json!({"active":rules.iter().filter(|rule| rule.revoked_at.is_none()).count(),"revoked":rules.iter().filter(|rule| rule.revoked_at.is_some()).count()})
        }
        Err(error) => failure(error),
    }
}

fn root(host: &NativeProjectHost, request: &UpsertVaultRule) -> Result<Option<PathBuf>, RuleError> {
    match &request.rule.bot_scope {
        VaultBotScope::Bot { bot_id } if admitted(host, bot_id) => {
            let project = host
                .registry()
                .get(bot_id)
                .ok()
                .flatten()
                .ok_or(StoreError::NotFound)?;
            Ok(Some(project.real_path.into()))
        }
        VaultBotScope::Bot { .. } => Err(StoreError::NotFound.into()),
        VaultBotScope::Global => {
            if request.rule.decision == VaultRuleDecision::AllowAlways {
                return Err(RuleError::NotPersistent);
            }
            let path = match &request.rule.scope_constraint {
                VaultScopeConstraint::ExternalDirectoryV1 { .. } => {
                    return Err(RuleError::NotPersistent);
                }
                VaultScopeConstraint::BrowserOrigin(_) => return Ok(None),
                VaultScopeConstraint::ExactPath { path }
                | VaultScopeConstraint::Subtree { path } => path,
                VaultScopeConstraint::RepoIdentity { repository }
                | VaultScopeConstraint::StructuredCommand { repository, .. } => &repository.path,
                VaultScopeConstraint::PageId { page_id } => {
                    let page = peer_store::pages::DocumentPages::new(host.data_home())
                        .record(page_id)
                        .map_err(|_| RuleError::Scope)?;
                    if !admitted(host, &page.owner_bot_id) {
                        return Err(RuleError::Scope);
                    }
                    return Ok(None);
                }
            };
            let mut possible = host
                .registry()
                .list()
                .map_err(|_| RuleError::Scope)?
                .into_iter()
                .filter(|entry| {
                    admitted(host, &entry.workspace_id)
                        && Path::new(path).starts_with(&entry.real_path)
                });
            let project = possible.next().ok_or(RuleError::Scope)?;
            if possible.next().is_some() {
                return Err(RuleError::Scope);
            }
            Ok(Some(project.real_path.into()))
        }
    }
}

fn revoke_image(
    host: &NativeProjectHost,
    request: RevokeVaultRule,
    at: &str,
) -> Result<(VaultApprovalRule, bool), RuleError> {
    let store = ApprovalStore::new(host.data_home());
    let policies = PolicyStore::new(host.data_home());
    let payload = json!(["revoke_image_grant", request]);
    if let Some(previous) = policies.image_revocation_receipt(&request.operation_id, &payload)? {
        return serde_json::from_value(previous)
            .map(|rule| (rule, false))
            .map_err(|_| StoreError::ReadFailed.into());
    }
    let now_ms = parse_iso_ms(at).unwrap_or_default();
    for entry in host.registry().list().map_err(|_| StoreError::ReadFailed)? {
        if !admitted(host, &entry.workspace_id) {
            continue;
        }
        for row in store.list(Some(&entry.workspace_id), None)? {
            if row["approvalId"] != request.rule_id {
                continue;
            }
            let projected = image_rule(&row, now_ms).ok_or(StoreError::NotFound)?;
            if projected.revision != request.expected_revision {
                return Err(RuleError::Revision(projected.revision));
            }
            if projected.revoked_at.is_some() {
                return Ok((projected, false));
            }
            let revoked = store.revoke_image_grant(&row, at, projected.revision + 1)?;
            let rule = image_rule(&revoked, now_ms).ok_or(StoreError::ReadFailed)?;
            policies.remember_image_revocation(&request.operation_id, &payload, &json!(rule))?;
            return Ok((rule, true));
        }
    }
    Err(StoreError::NotFound.into())
}

pub(super) fn handle(ctx: &ServerContext, method: &str, params: Value) -> Result<Value, RpcError> {
    let host = ctx.project_host.host();
    let store = PolicyStore::new(host.data_home());
    if method == peer_contract::registry::VAULT_RULES_LIST {
        let query: ListRules = if params.is_null() {
            ListRules::default()
        } else {
            parameters(params)?
        };
        let rules = match list(host, query.include_revoked) {
            Ok(rules) => rules,
            Err(error) => return Ok(failure(error)),
        };
        let mut visible = Vec::with_capacity(rules.len());
        for rule in rules {
            if let VaultScopeConstraint::ExternalDirectoryV1 { path, .. } = &rule.scope_constraint {
                let VaultBotScope::Bot { bot_id } = &rule.bot_scope else {
                    continue;
                };
                if query.bot_scope.as_ref() != Some(&rule.bot_scope) {
                    continue;
                }
                if !query.include_revoked {
                    let project = match host.registry().get(bot_id) {
                        Ok(Some(project)) => project,
                        Ok(None) => continue,
                        Err(_) => return Ok(failure(StoreError::ReadFailed.into())),
                    };
                    match peer_store::vault_rules::external_directory(
                        host.data_home(),
                        bot_id,
                        Path::new(&project.real_path),
                        Path::new(path),
                    ) {
                        Ok(Some(current)) if current == rule.scope_constraint => {}
                        Ok(_) | Err(StoreError::NotFound | StoreError::OutOfScope) => continue,
                        Err(error) => return Ok(failure(error.into())),
                    }
                }
            }
            if query
                .bot_scope
                .as_ref()
                .is_none_or(|scope| scope == &rule.bot_scope)
                && query
                    .decision
                    .is_none_or(|decision| decision == rule.decision)
            {
                visible.push(rule);
            }
        }
        return Ok(
            match window(
                visible,
                &(&query.bot_scope, query.decision, query.include_revoked),
                &query.page,
            ) {
                Ok(page) => {
                    json!({"ok":true,"items":page.items,"snapshotRevision":page.snapshot_revision,"nextCursor":page.next_cursor})
                }
                Err(error) => json!({"ok":false,"code":error.code}),
            },
        );
    }
    let at = now_iso();
    let changed = match method {
        "vault.rules.upsert" => {
            let request: UpsertVaultRule = parameters(params)?;
            root(host, &request)
                .and_then(|root| store.upsert_vault_rule(request, root.as_deref(), &at))
        }
        peer_contract::registry::VAULT_RULES_REVOKE => {
            let request: RevokeVaultRule = parameters(params)?;
            if request.rule_id.starts_with("image-") {
                revoke_image(host, request, &at)
            } else {
                store.revoke_vault_rule(request, &at)
            }
        }
        _ => return Err(RpcError::method_not_found(method)),
    };
    Ok(match changed {
        Ok((rule, broadcast)) => {
            if broadcast {
                ctx.project_host
                    .emit_vault_changed(peer_contract::events::VaultChanged {
                        r#type: "rule".into(),
                        scope: rule.bot_scope.clone(),
                        revision: peer_contract::events::WireRevision::Counter(rule.revision),
                    });
            }
            json!({"ok":true,"rule":rule})
        }
        Err(error) => failure(error),
    })
}

#[cfg(test)]
mod stage2_tests {
    use super::*;
    use crate::{CoreEngine, CoreServerConfig};
    use peer_runtime::CancellationToken;
    use std::sync::Arc;

    #[tokio::test]
    async fn stage2_vault_rules_list_never_hides_external_dir_rules_on_policy_busy() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let cancel = CancellationToken::new();
        let engine = Arc::new(CoreEngine::new(config, cancel.clone(), None).unwrap());
        let ctx = engine.context_for_client(1);
        let created = crate::project_bot_live::handle_create(
            &ctx,
            json!({"path": workspace.path(), "displayName": "VaultListTest"}),
        )
        .await
        .unwrap();
        let ws = created["workspaceId"].as_str().unwrap();
        let store = PolicyStore::new(home.path());
        let at = now_iso();
        store
            .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, &at, None)
            .unwrap();
        let policy = store.read_or_register(ws, &at).unwrap();

        // Seed one normal ExactPath Deny rule via normal API so vault.sqlite exists cleanly.
        let ws_file = std::fs::canonicalize(workspace.path())
            .unwrap()
            .join("secret.txt");
        std::fs::write(&ws_file, "x").unwrap();
        let deny_req = UpsertVaultRule {
            operation_id: "op-seed-deny".into(),
            expected_revision: None,
            rule: peer_protocol::vault::VaultRuleDraft {
                id: None,
                bot_scope: VaultBotScope::Bot { bot_id: ws.into() },
                capability: "local.file.read".into(),
                scope_constraint: VaultScopeConstraint::ExactPath {
                    path: ws_file.to_string_lossy().into_owned(),
                },
                decision: VaultRuleDecision::Deny,
            },
        };
        let (deny_rule, _) = store
            .upsert_vault_rule(deny_req, Some(workspace.path()), &at)
            .unwrap();

        // Inject a synthetic ExternalDirectoryV1 rule row directly into isolated test vault.sqlite.
        let ext_rule = VaultApprovalRule {
            id: "ext-rule-1".into(),
            bot_scope: VaultBotScope::Bot { bot_id: ws.into() },
            capability: "local.file.write".into(),
            scope_constraint: VaultScopeConstraint::ExternalDirectoryV1 {
                path: "/private/tmp/synthetic-ext".into(),
                volume: "1".into(),
                directory_id: "2".into(),
                parent_conversation_id: policy.conversation_id.clone(),
                policy_revision: policy.revision,
                workspace_identity: "1:1".into(),
            },
            decision: VaultRuleDecision::AllowAlways,
            created_at: at.clone(),
            last_matched_at: None,
            match_count: 0,
            revision: 1,
            revoked_at: None,
            source: VaultRuleSource::Approval {
                approval_id: "ap-ext-1".into(),
            },
        };
        {
            let vdb = rusqlite::Connection::open(home.path().join("project-runtime/vault.sqlite"))
                .unwrap();
            vdb.execute(
                "INSERT INTO vault_rules(id,bot_id,capability,revision,revoked,document) VALUES (?1,?2,?3,1,0,?4)",
                rusqlite::params![
                    ext_rule.id,
                    ws,
                    ext_rule.capability,
                    serde_json::to_string(&ext_rule).unwrap()
                ],
            )
            .unwrap();
        }

        let query = json!({"botScope": {"kind": "bot", "botId": ws}});

        // 1. Policy DB busy (BEGIN EXCLUSIVE before any reader caches a shared lock on this fresh DB):
        //    ExternalDirectoryV1 validity is UNCERTAIN, so vault.rules.list MUST fail instead of
        //    silently hiding it and returning ok:true!
        {
            let lock_conn =
                rusqlite::Connection::open(home.path().join("project-runtime/bot-access.sqlite"))
                    .unwrap();
            lock_conn
                .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")
                .unwrap();

            let busy = handle(
                &ctx,
                peer_contract::registry::VAULT_RULES_LIST,
                query.clone(),
            )
            .unwrap();
            assert_eq!(
                busy["ok"], false,
                "policy observation failure must not produce ok:true hiding ExternalDirectoryV1: {busy}"
            );
            assert_eq!(busy["code"], "STORE_LOCK_BUSY", "{busy}");

            lock_conn.execute_batch("ROLLBACK;").unwrap();
        }

        // 2. Unlocked: inapplicable synthetic ExternalDirectoryV1 path is genuinely filtered out,
        //    while unrelated active ExactPath Deny rule remains visible!
        let normal = handle(
            &ctx,
            peer_contract::registry::VAULT_RULES_LIST,
            query.clone(),
        )
        .unwrap();
        assert_eq!(normal["ok"], true, "{normal}");
        let items = normal["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{normal}");
        assert_eq!(items[0]["id"], deny_rule.id);

        // 3. Out-of-scope policy (profile conversation != policy conversation -> OutOfScope)
        //    genuinely filters ExternalDirectoryV1 while keeping the admitted bot's Deny rule.
        let profile_path = home.path().join("projects").join(ws).join("profile.json");
        let orig_profile = std::fs::read_to_string(&profile_path).unwrap();
        std::fs::write(
            &profile_path,
            orig_profile.replace(&policy.conversation_id, "other-conv-id"),
        )
        .unwrap();
        let out_of_scope = handle(&ctx, peer_contract::registry::VAULT_RULES_LIST, query).unwrap();
        assert_eq!(out_of_scope["ok"], true, "{out_of_scope}");
        let items = out_of_scope["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{out_of_scope}");
        assert_eq!(items[0]["id"], deny_rule.id);
        std::fs::write(&profile_path, orig_profile).unwrap();

        engine.shutdown_and_drain().await;
    }
}
