mod rules;
use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::workspace_index::{IndexPage, window};
use peer_store::vault::{Vault, VaultError};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn parameters<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|_| RpcError::invalid_params("Invalid Vault parameters"))
}

fn empty(params: &Value) -> Result<(), RpcError> {
    if params.is_null() || params.as_object().is_some_and(|value| value.is_empty()) {
        Ok(())
    } else {
        Err(RpcError::invalid_params("Expected empty Vault parameters"))
    }
}

fn failure(error: VaultError) -> Value {
    let mut reply = json!({"ok": false, "code": error.code()});
    match error {
        VaultError::Sensitive { line, field, kind } => {
            reply["diagnostic"] = json!({"line": line, "field": field, "kind": kind});
        }
        VaultError::RevisionConflict { revision } => reply["revision"] = json!(revision),
        _ => {}
    }
    reply
}

fn by_id(params: &Value) -> Result<&str, RpcError> {
    params["templateId"]
        .as_str()
        .ok_or_else(|| RpcError::invalid_params("Expected templateId"))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RevokeBrowserGrant {
    workspace_id: String,
    conversation_id: String,
    tool_call_id: String,
    operation_id: String,
}

pub(crate) fn revoke_browser_grant(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let request: RevokeBrowserGrant = parameters(params)?;
    let host = ctx.project_host.host();
    if !host
        .profiles()
        .read(&request.workspace_id)
        .is_some_and(|p| p.is_active())
    {
        return Ok(json!({"ok":false,"code":"SCOPE_DENIED"}));
    }
    let store = peer_store::PolicyStore::new(host.data_home());
    Ok(store
        .revoke_browser_call(
            &request.workspace_id,
            &request.conversation_id,
            &request.tool_call_id,
            &request.operation_id,
        )
        .unwrap_or_else(|e| json!({"ok":false,"code":e.code()})))
}

pub(crate) fn handle(ctx: &ServerContext, method: &str, params: Value) -> Result<Value, RpcError> {
    if matches!(
        method,
        peer_contract::registry::VAULT_RULES_LIST
            | "vault.rules.upsert"
            | peer_contract::registry::VAULT_RULES_REVOKE
    ) {
        return rules::handle(ctx, method, params);
    }
    let host = ctx.project_host.host();
    let vault = Vault::new(host.data_home());
    let (result, notification) = match method {
        peer_contract::registry::VAULT_SUMMARY => {
            empty(&params)?;
            let global_rules = match vault.global_rules() {
                Ok(rules) => json!({"revision": rules.revision}),
                Err(error) => failure(error),
            };
            let templates = match vault.templates() {
                Ok(templates) => templates,
                Err(error) => return Ok(failure(error)),
            };
            let memory_indexes = host
                .vault_memory_indexes()
                .map_err(|_| RpcError::internal_error("Vault memory index unavailable"))?;
            (
                Ok(
                    json!({"ok": true, "globalRules": global_rules, "templates": templates, "memoryIndexes": memory_indexes, "approvalRules": rules::summary(host)}),
                ),
                None,
            )
        }
        peer_contract::registry::VAULT_GLOBAL_RULES_GET => {
            empty(&params)?;
            (vault.global_rules().map(|rules| json!({"ok": true, "revision": rules.revision, "content": rules.content})), None)
        }
        peer_contract::registry::VAULT_GLOBAL_RULES_SET => {
            match vault.set_global_rules(parameters(params)?) {
                Ok((rules, changed)) => (
                    Ok(json!({"ok": true, "revision": rules.revision, "content": rules.content})),
                    changed.then(|| peer_contract::events::VaultChanged {
                        r#type: "global_rules".into(),
                        scope: peer_contract::vault::VaultBotScope::Global,
                        revision: peer_contract::events::WireRevision::Digest(rules.revision),
                    }),
                ),
                Err(error) => (Err(error), None),
            }
        }
        "vault.templates.list" => {
            let page: IndexPage = if params.is_null() {
                IndexPage::default()
            } else {
                parameters(params)?
            };
            let templates = match vault.templates() {
                Ok(templates) => templates,
                Err(error) => return Ok(failure(error)),
            };
            let reply = match window(templates, &"vault.templates", &page) {
                Ok(page) => {
                    json!({"ok":true,"items":page.items,"snapshotRevision":page.snapshot_revision,"nextCursor":page.next_cursor})
                }
                Err(error) => json!({"ok": false, "code": error.code}),
            };
            (Ok(reply), None)
        }
        "vault.templates.get" => (
            vault
                .template(by_id(&params)?)
                .map(|template| json!({"ok": true, "template": template})),
            None,
        ),
        "vault.templates.save" => match vault.save_template(parameters(params)?) {
            Ok((template, changed)) => (
                Ok(json!({"ok": true, "template": template})),
                changed.then(|| peer_contract::events::VaultChanged {
                    r#type: "template".into(),
                    scope: peer_contract::vault::VaultBotScope::Global,
                    revision: peer_contract::events::WireRevision::Digest(
                        template.summary.revision,
                    ),
                }),
            ),
            Err(error) => (Err(error), None),
        },
        "vault.templates.delete" => match vault.delete_template(parameters(params)?) {
            Ok((template, changed)) => (
                Ok(json!({"ok": true, "template": template})),
                changed.then(|| peer_contract::events::VaultChanged {
                    r#type: "template".into(),
                    scope: peer_contract::vault::VaultBotScope::Global,
                    revision: peer_contract::events::WireRevision::Digest(template.revision),
                }),
            ),
            Err(error) => (Err(error), None),
        },
        _ => return Err(RpcError::method_not_found(method)),
    };
    if let Some(notification) = notification {
        ctx.project_host.emit_vault_changed(notification);
    }
    Ok(result.unwrap_or_else(failure))
}
