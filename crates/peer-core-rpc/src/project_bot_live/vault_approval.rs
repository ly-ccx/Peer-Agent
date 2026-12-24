use super::*;

type Admission = fn(&Value) -> Result<Value, &'static str>;

pub(super) async fn decide(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    decide_inner(ctx, params, None::<Admission>).await
}

pub(super) async fn decide_remote(
    ctx: &ServerContext,
    params: Value,
    authorize: impl FnOnce(&Value) -> Result<Value, &'static str>,
) -> Result<Value, RpcError> {
    decide_inner(ctx, params, Some(authorize)).await
}

async fn decide_inner(
    ctx: &ServerContext,
    mut params: Value,
    authorize: Option<impl FnOnce(&Value) -> Result<Value, &'static str>>,
) -> Result<Value, RpcError> {
    use peer_protocol::vault::VaultScopeConstraint;
    use peer_store::vault_rules::ApprovalIntent;

    let _decision_guard = ctx.project_write_guard(&params).await;
    let remote = authorize.is_some();
    if let Some(fields) = params.as_object_mut() {
        fields.remove("remoteDecision");
    }
    let decision = params["decision"].as_str().unwrap_or_default().to_owned();
    let decision = decision.as_str();
    let explicit = matches!(decision, "allow_once" | "allow_always")
        || decision == "deny"
            && (params.get("operationId").is_some()
                || params.get("expectedPolicyRevision").is_some());
    if !explicit
        && decision != "deny"
        && params["workspaceId"]
            .as_str()
            .zip(params["approvalId"].as_str())
            .and_then(|(ws, id)| find_approval(&ctx.config.data_home, ws, id))
            .is_some_and(|r| r["approvalScope"].get("groupReview").is_some())
    {
        return Ok(ok_fail("GROUP_REVIEW_REQUIRED"));
    }
    if !explicit
        && decision != "deny"
        && let Some(row) = params["workspaceId"]
            .as_str()
            .zip(params["approvalId"].as_str())
            .and_then(|(ws, id)| find_approval(&ctx.config.data_home, ws, id))
        && row["approvalScope"].get("fileReview").is_some()
    {
        return Ok(ok_fail("FILE_REVIEW_REQUIRED"));
    }
    if !explicit {
        return decide_approval_legacy(ctx, params, None).await;
    }
    let workspace = params["workspaceId"]
        .as_str()
        .filter(|id| is_valid_workspace_id(id));
    let approval = params["approvalId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 200);
    let operation = params["operationId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 160);
    let (Some(workspace), Some(approval), Some(operation)) = (workspace, approval, operation)
    else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    let (workspace, approval, operation) = (
        workspace.to_owned(),
        approval.to_owned(),
        operation.to_owned(),
    );
    let (workspace, approval, operation) =
        (workspace.as_str(), approval.as_str(), operation.as_str());
    if params.get("duration").is_some()
        || decision != "allow_always" && params.get("ruleScopeOverride").is_some()
    {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let home = &ctx.config.data_home;
    let policy_store = PolicyStore::new(home);
    let Ok(policy) = policy_store.read_existing(workspace) else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    let remote_row = if let Some(authorize) = authorize {
        let Some(row) = find_approval(home, workspace, approval) else {
            return Ok(ok_fail("NOT_FOUND"));
        };
        let facts = match authorize(&row) {
            Ok(facts) => facts,
            Err(code) => return Ok(ok_fail(code)),
        };
        params["remoteDecision"] = facts;
        params["expectedPolicyRevision"] = json!(policy.revision);
        Some(row)
    } else {
        None
    };
    match policy_store.vault_approval_receipt(operation, &params) {
        Ok(Some(reply)) => return Ok(reply),
        Ok(None) => (),
        Err(error) => return Ok(ok_fail(error.code())),
    }
    let pending = match policy_store.vault_approval_pending(operation, &params) {
        Ok(pending) => pending,
        Err(error) => return Ok(ok_fail(error.code())),
    };
    let Some(row) = remote_row.or_else(|| find_approval(home, workspace, approval)) else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    if let Some(plan) = row["approvalScope"].get("groupReview")
        && decision != "deny"
        && (remote
            || decision != "allow_once"
            || plan["version"] != 1
            || plan["digest"].as_str().is_none_or(str::is_empty)
            || params["reviewDigest"] != plan["digest"])
    {
        return Ok(ok_fail("GROUP_REVIEW_REQUIRED"));
    }
    if let Some(plan) = row["approvalScope"].get("fileReview")
        && decision != "deny"
        && (remote
            || plan["version"] != 1
            || plan["digest"].as_str().is_none()
            || params["reviewDigest"] != plan["digest"])
    {
        return Ok(ok_fail("FILE_REVIEW_REQUIRED"));
    }
    if pending
        && matches!(
            row["state"].as_str(),
            Some("approved" | "denied" | "expired" | "cancelled" | "stale")
        )
    {
        let outcome = match (decision, row["state"].as_str(), row["decidedBy"].as_str()) {
            ("allow_once", Some("approved"), Some("local_ui"))
            | ("deny", Some("denied"), Some("local_ui")) => json!({"ok":true,"approval":row}),
            ("allow_always", Some("approved"), _) => {
                // A committed rule and its receipt share a transaction. An
                // orphaned log approval can never recover as a fresh grant.
                ok_fail("VAULT_APPROVAL_NOT_COMMITTED")
            }
            _ => ok_fail("APPROVAL_NOT_LIVE"),
        };
        return Ok(policy_store
            .remember_approval_result(operation, &params, &outcome)
            .unwrap_or_else(|error| ok_fail(error.code())));
    }
    let stamp = format!(
        "bot:{}:{}:{}",
        workspace, policy.conversation_id, policy.revision
    );
    if params["expectedPolicyRevision"].as_u64() != Some(policy.revision)
        && params["expectedPolicyRevision"].as_str() != Some(stamp.as_str())
    {
        return Ok(json!({"ok":false,"code":"REVISION_CONFLICT","policyRevision":policy.revision}));
    }
    if decision == "allow_always" {
        if !ApprovalStore::is_project_turn(&row)
            || !row["allowedDecisions"]
                .as_array()
                .is_some_and(|values| values.iter().any(|value| value == "allow_always"))
        {
            return Ok(ok_fail("PERSISTENT_RULE_NOT_ALLOWED"));
        }
        if row["state"] != "open"
            || check_policy_stamp_for_approval(home, &row).is_err()
            || row["deadlineAt"]
                .as_str()
                .and_then(parse_iso_ms)
                .is_none_or(|deadline| deadline <= parse_iso_ms(&now_iso()).unwrap_or_default())
            || ctx.project_host.is_live_approval_mirrored(approval) != Some(false)
            || !ctx.project_host.host().holds_lease(workspace)
        {
            let reply = ok_fail("APPROVAL_NOT_LIVE");
            return Ok(if pending {
                policy_store
                    .remember_approval_result(operation, &params, &reply)
                    .unwrap_or_else(|error| ok_fail(error.code()))
            } else {
                reply
            });
        }
        let Ok(observed) =
            serde_json::from_value::<VaultScopeConstraint>(row["suggestedRuleScope"].clone())
        else {
            return Ok(ok_fail("PERSISTENT_RULE_NOT_ALLOWED"));
        };
        let override_scope = match params.get("ruleScopeOverride") {
            Some(value) => match serde_json::from_value(value.clone()) {
                Ok(scope) => Some(scope),
                Err(_) => return Ok(ok_fail("INVALID_RULE_SCOPE")),
            },
            None => None,
        };
        let Some(project) = ctx
            .project_host
            .host()
            .registry()
            .get(workspace)
            .ok()
            .flatten()
        else {
            return Ok(ok_fail("NOT_FOUND"));
        };
        let intent = ApprovalIntent {
            operation_id: operation.to_owned(),
            approval_id: approval.to_owned(),
            workspace: workspace.to_owned(),
            policy_revision: policy.revision,
            observed,
            override_scope,
        };
        if let Err(error) = policy_store.prepare_vault_approval(
            intent,
            &row,
            &params,
            Path::new(&project.real_path),
            &now_iso(),
        ) {
            return Ok(ok_fail(error.code()));
        }
        if ctx
            .project_host
            .settle_live_approval(approval, LocalPermissionDecision::ApprovePersistent)
            != Some(false)
        {
            let reply = ok_fail("APPROVAL_NOT_LIVE");
            return Ok(policy_store
                .remember_approval_result(operation, &params, &reply)
                .unwrap_or_else(|error| ok_fail(error.code())));
        }
        for _ in 0..100 {
            match policy_store.vault_approval_receipt(operation, &params) {
                Ok(Some(reply)) => {
                    ctx.project_host.emit_changed(vec![workspace.to_owned()]);
                    if reply["ok"] == true
                        && let Some(revision) =
                            crate::server::event_record(reply["revision"].clone())
                    {
                        let _ = ctx
                            .peer
                            .emit::<peer_contract::registry::VaultChangedSpec>(
                                peer_contract::events::VaultChanged {
                                    r#type: "rule".into(),
                                    scope: peer_contract::vault::VaultBotScope::Bot {
                                        bot_id: workspace.into(),
                                    },
                                    revision,
                                },
                            )
                            .await;
                    }
                    return Ok(reply);
                }
                Err(error) => return Ok(ok_fail(error.code())),
                Ok(None) => (),
            }
            if find_approval(home, workspace, approval).is_some_and(|row| {
                matches!(
                    row["state"].as_str(),
                    Some("denied" | "expired" | "cancelled" | "stale")
                )
            }) {
                let reply = ok_fail("APPROVAL_NOT_LIVE");
                return Ok(policy_store
                    .remember_approval_result(operation, &params, &reply)
                    .unwrap_or_else(|error| ok_fail(error.code())));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        return Ok(ok_fail("APPROVAL_COMMIT_PENDING"));
    }
    if approval_terminal_state(row["state"].as_str().unwrap_or_default()) {
        return Ok(ok_fail("APPROVAL_NOT_LIVE"));
    }
    if let Err(error) = policy_store.prepare_vault_choice(operation, &params, &row, policy.revision)
    {
        return Ok(ok_fail(error.code()));
    }
    let legacy = if decision == "allow_once" {
        json!({"workspaceId":workspace,"approvalId":approval,"decision":"approve","duration":"once"})
    } else {
        json!({"workspaceId":workspace,"approvalId":approval,"decision":"deny"})
    };
    let mut result = decide_approval_legacy(ctx, legacy, remote.then_some(&row)).await?;
    if result["ok"] != true || result["decisionPending"] == true {
        return Ok(result);
    }
    if remote {
        result["remoteDecision"] = params["remoteDecision"].clone();
    }
    Ok(policy_store
        .remember_approval_result(operation, &params, &result)
        .unwrap_or_else(|error| ok_fail(error.code())))
}
