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

pub(crate) fn explicit_vault_choice(params: &Value) -> bool {
    matches!(
        params["decision"].as_str(),
        Some("allow_once" | "allow_always")
    ) || params["decision"] == "deny"
        && (params.get("operationId").is_some() || params.get("expectedPolicyRevision").is_some())
}

fn policy_read_error_code(error: StoreError) -> &'static str {
    match error {
        // Keep out-of-scope targets indistinguishable from missing ones on this RPC.
        StoreError::NotFound | StoreError::OutOfScope | StoreError::InvalidInput => "NOT_FOUND",
        _ => "POLICY_UNAVAILABLE",
    }
}

fn approval_rule_error_code(error: peer_store::vault_rules::RuleError) -> &'static str {
    match error {
        peer_store::vault_rules::RuleError::Store(
            StoreError::NotFound | StoreError::OutOfScope | StoreError::InvalidInput,
        ) => "NOT_FOUND",
        peer_store::vault_rules::RuleError::Store(
            StoreError::LockBusy
            | StoreError::VersionChanged
            | StoreError::ReadFailed
            | StoreError::PolicyUnavailable,
        ) => "POLICY_UNAVAILABLE",
        other => other.code(),
    }
}

async fn decide_inner(
    ctx: &ServerContext,
    mut params: Value,
    authorize: Option<impl FnOnce(&Value) -> Result<Value, &'static str>>,
) -> Result<Value, RpcError> {
    use peer_protocol::vault::VaultScopeConstraint;
    use peer_store::vault_rules::{ApprovalIntent, ApprovalReplay};

    let _decision_guard = ctx.project_write_guard(&params).await;
    let remote = authorize.is_some();
    if let Some(fields) = params.as_object_mut() {
        fields.remove("remoteDecision");
    }
    let decision = params["decision"].as_str().unwrap_or_default().to_owned();
    let decision = decision.as_str();
    let explicit = explicit_vault_choice(&params);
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
    let policy = match policy_store.read_existing(workspace) {
        Ok(policy) => policy,
        Err(error) => return Ok(ok_fail(policy_read_error_code(error))),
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
    let pending = match policy_store.approval_replay(operation, &params) {
        Ok(ApprovalReplay::Completed(reply)) => return Ok(reply),
        Ok(ApprovalReplay::Pending) => true,
        Ok(ApprovalReplay::Vacant) => false,
        Err(error) => return Ok(ok_fail(approval_rule_error_code(error))),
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
    if pending {
        // The original waiter may still be between the log and the Vault
        // commit. Never consume it twice or seal a speculative failure.
        if row["state"] != "stale"
            && !approval_terminal_state(row["state"].as_str().unwrap_or_default())
        {
            return Ok(ok_fail("APPROVAL_COMMIT_PENDING"));
        }
        let mut outcome = match (decision, row["state"].as_str(), row["decidedBy"].as_str()) {
            ("allow_once", Some("approved"), Some("local_ui"))
            | ("deny", Some("denied"), Some("local_ui")) => json!({"ok":true,"approval":row}),
            ("allow_always", Some("approved"), _) => {
                return Ok(
                    match policy_store.vault_approval_receipt(operation, &params) {
                        Ok(Some(result)) => result,
                        Ok(None) => ok_fail("VAULT_APPROVAL_NOT_COMMITTED"),
                        Err(error) => ok_fail(approval_rule_error_code(error)),
                    },
                );
            }
            _ => ok_fail("APPROVAL_NOT_LIVE"),
        };
        if remote && outcome["ok"] == true {
            outcome["remoteDecision"] = params["remoteDecision"].clone();
        }
        return Ok(policy_store
            .remember_approval_result(operation, &params, &outcome)
            .unwrap_or_else(|error| ok_fail(approval_rule_error_code(error))));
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
        match check_policy_stamp_for_approval(home, &row) {
            Ok(true) => {}
            Ok(false) => return Ok(ok_fail("APPROVAL_NOT_LIVE")),
            Err(error) => return Ok(ok_fail(policy_read_error_code(error))),
        }
        if row["state"] != "open"
            || row["deadlineAt"]
                .as_str()
                .and_then(parse_iso_ms)
                .is_none_or(|deadline| deadline <= parse_iso_ms(&now_iso()).unwrap_or_default())
            || ctx.project_host.is_live_approval_mirrored(approval) != Some(false)
            || !ctx.project_host.host().holds_lease(workspace)
        {
            return Ok(ok_fail("APPROVAL_NOT_LIVE"));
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
            return Ok(ok_fail(approval_rule_error_code(error)));
        }
        if ctx
            .project_host
            .settle_live_approval(approval, LocalPermissionDecision::ApprovePersistent)
            != Some(false)
        {
            let reply = ok_fail("APPROVAL_NOT_LIVE");
            return Ok(policy_store
                .remember_approval_result(operation, &params, &reply)
                .unwrap_or_else(|error| ok_fail(approval_rule_error_code(error))));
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
                Err(error) => return Ok(ok_fail(approval_rule_error_code(error))),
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
                    .unwrap_or_else(|error| ok_fail(approval_rule_error_code(error))));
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
        return Ok(ok_fail(approval_rule_error_code(error)));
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
        .unwrap_or_else(|error| ok_fail(approval_rule_error_code(error))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_protocol::vault::VaultScopeConstraint;
    use peer_store::{HostApproval, ProjectTurnApproval};

    #[cfg(not(feature = "local-acceptance"))]
    async fn approval_host() -> (tempfile::TempDir, std::sync::Arc<crate::CoreEngine>) {
        let home = tempfile::tempdir().unwrap();
        let config = crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let engine =
            crate::CoreEngine::new(config, peer_runtime::CancellationToken::new(), None).unwrap();
        (home, engine)
    }

    #[cfg(feature = "local-acceptance")]
    async fn approval_host() -> (
        crate::daemon::acceptance::tests::Serving,
        std::sync::Arc<crate::CoreEngine>,
    ) {
        crate::daemon::acceptance::tests::Serving::start("0.1.0-test").await
    }

    #[tokio::test]
    async fn semantic_pending_retries_never_decide_or_reconstruct_a_grant() {
        let (home, engine) = approval_host().await;
        let workspace = tempfile::tempdir().unwrap();
        // Internal domain handler, never a registered or negotiated desktop client.
        let ctx = engine.context_for_client(0);
        assert!(!ctx.input_negotiated() && !ctx.receipt_negotiated());
        let created = handle_create(
            &ctx,
            json!({"path":workspace.path(),"displayName":"Replay"}),
        )
        .await
        .unwrap();
        let ws = created["workspaceId"].as_str().unwrap();
        let at = now_iso();
        let store = PolicyStore::new(home.path());
        store
            .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, &at, None)
            .unwrap();
        let policy = store.read_or_register(ws, &at).unwrap();
        let stamp = format!("bot:{ws}:{}:{}", policy.conversation_id, policy.revision);
        let approvals = ApprovalStore::new(home.path());
        let root = workspace.path().canonicalize().unwrap();
        let file = root.join("note.txt");
        std::fs::write(&file, "test").unwrap();
        let scope = VaultScopeConstraint::ExactPath {
            path: file.to_string_lossy().into_owned(),
        };
        for decision in ["deny", "allow_once", "allow_always"] {
            let opened = approvals
                .open_project_turn(
                    &HostApproval {
                        approval_id: decision,
                        workspace_id: Some(ws),
                        conversation_id: &policy.conversation_id,
                        stream_id: "turn",
                        plan_id: None,
                        session_id: None,
                        capability_id: "local.file.read",
                        args_digest: &"a".repeat(64),
                        policy_revision: &stamp,
                        created_at: &at,
                        deadline_at: Some("2099-01-01T00:00:00Z"),
                    },
                    ProjectTurnApproval {
                        tool_call_id: "call",
                        operation_digest: &"b".repeat(64),
                        scope: &json!({"file":"note.txt"}),
                        suggested_rule_scope: Some(&scope),
                        review: Some("fixture"),
                        runtime_worker: None,
                    },
                )
                .unwrap();
            let req = json!({"operationId":decision,"approvalId":decision,"workspaceId":ws,"decision":decision,"expectedPolicyRevision":stamp,"extra":[{"x":1,"y":2}]});
            if decision == "allow_always" {
                store
                    .prepare_vault_approval(
                        peer_store::vault_rules::ApprovalIntent {
                            operation_id: decision.into(),
                            approval_id: decision.into(),
                            workspace: ws.into(),
                            policy_revision: policy.revision,
                            observed: scope.clone(),
                            override_scope: None,
                        },
                        &opened,
                        &req,
                        &root,
                        &at,
                    )
                    .unwrap();
            } else {
                store
                    .prepare_vault_choice(decision, &req, &opened, policy.revision)
                    .unwrap();
            }
            let mut q = req.clone();
            q.as_object_mut().unwrap().sort_keys();
            q["extra"] = json!([{"y":2,"x":1}]);
            q["remoteDecision"] = json!({"spoofed":true});
            let pending = handle_decide_approval(&ctx, q.clone()).await.unwrap();
            assert_eq!(pending["code"], "APPROVAL_COMMIT_PENDING", "{pending}");
            assert_eq!(
                approvals.find_project_approval(ws, decision).unwrap(),
                Some(opened.clone())
            );
            let mut other = q.clone();
            other["approvalId"] = json!("other");
            assert_eq!(
                handle_decide_approval(&ctx, other).await.unwrap()["code"],
                "OPERATION_ID_CONFLICT"
            );
            let (state, reason) = match decision {
                "deny" => (ApprovalState::Denied, Some("local_user_denied")),
                "allow_once" => (ApprovalState::Approved, None),
                _ => (ApprovalState::Approved, Some("local_user_allowed_always")),
            };
            let decided = approvals
                .decide(
                    &opened,
                    state,
                    ApprovalDecision::LocalUser,
                    &at,
                    reason,
                    None,
                )
                .unwrap();
            let result = handle_decide_approval(&ctx, q.clone()).await.unwrap();
            if decision == "allow_always" {
                assert_eq!(result["code"], "VAULT_APPROVAL_NOT_COMMITTED");
                assert!(store.vault_approval_pending(decision, &req).unwrap());
                assert!(store.vault_rules(true).unwrap().is_empty());
            } else {
                assert_eq!(result, json!({"ok":true,"approval":decided}));
            }
            assert_eq!(
                handle_decide_approval(&ctx, req.clone()).await.unwrap(),
                result
            );
            assert_eq!(
                handle_remote_approval(&ctx, q.clone(), |_| Err("DEVICE_REVOKED"))
                    .await
                    .unwrap()["code"],
                "DEVICE_REVOKED"
            );
            assert_eq!(
                handle_remote_approval(&ctx, q, |_| Ok(json!({"device":"different"})))
                    .await
                    .unwrap()["code"],
                "OPERATION_ID_CONFLICT"
            );
            assert_eq!(
                approvals.find_project_approval(ws, decision).unwrap(),
                Some(decided)
            );
        }
        #[cfg(not(feature = "local-acceptance"))]
        engine.shutdown.cancel();
        #[cfg(feature = "local-acceptance")]
        home.finish().await;
    }

    fn readonly_vault_counts(home: &Path) -> (i64, i64, i64, i64) {
        let path = home.join("project-runtime/vault.sqlite");
        if !path.try_exists().unwrap() {
            return (0, 0, 0, 0);
        }
        let db = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let count = |table: &str| -> i64 {
            db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        (
            count("vault_approval_intents"),
            count("vault_rule_operations"),
            count("vault_rules"),
            count("vault_rule_events"),
        )
    }

    #[tokio::test]
    async fn stage2_vault_approval_read_errors_scope_and_receipts() {
        use peer_store::vault_rules::{ApprovalReplay, RuleError};

        let (home, engine) = approval_host().await;
        let workspace = tempfile::tempdir().unwrap();
        // Internal domain handler, never a registered or negotiated desktop client.
        let ctx = engine.context_for_client(0);
        assert!(!ctx.input_negotiated() && !ctx.receipt_negotiated());
        let created = handle_create(
            &ctx,
            json!({"path":workspace.path(),"displayName":"ScopeAudit"}),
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
        let stamp = format!("bot:{ws}:{}:{}", policy.conversation_id, policy.revision);
        let approvals = ApprovalStore::new(home.path());
        let root = std::fs::canonicalize(workspace.path()).unwrap();
        let target = root.join("note.txt");
        std::fs::write(&target, "hi").unwrap();
        let scope = VaultScopeConstraint::ExactPath {
            path: target.to_string_lossy().into_owned(),
        };
        let opened = approvals
            .open_project_turn(
                &HostApproval {
                    approval_id: "ap-busy",
                    workspace_id: Some(ws),
                    conversation_id: &policy.conversation_id,
                    stream_id: "turn-1",
                    plan_id: None,
                    session_id: None,
                    capability_id: "local.file.read",
                    args_digest: &"a".repeat(64),
                    policy_revision: &stamp,
                    created_at: &at,
                    deadline_at: Some("2099-01-01T00:00:00Z"),
                },
                ProjectTurnApproval {
                    tool_call_id: "call-1",
                    operation_digest: &"a".repeat(64),
                    scope: &json!({"file":"note.txt"}),
                    suggested_rule_scope: Some(&scope),
                    review: Some("fixture"),
                    runtime_worker: None,
                },
            )
            .unwrap();
        let req = json!({
            "operationId": "op-busy-1",
            "approvalId": "ap-busy",
            "workspaceId": ws,
            "decision": "allow_once",
            "expectedPolicyRevision": stamp,
        });

        // 1. Unrecognized workspace -> NOT_FOUND (zero existence leak).
        let missing = handle_decide_approval(
            &ctx,
            json!({
                "operationId": "op-missing",
                "approvalId": "ap-busy",
                "workspaceId": "no-such-workspace",
                "decision": "allow_once",
                "expectedPolicyRevision": 1,
            }),
        )
        .await
        .unwrap();
        assert_eq!(missing["code"], "NOT_FOUND", "{missing}");

        // 2. Out-of-scope workspace (profile conversation != policy conversation) -> NOT_FOUND
        //    Preserves original visibility hiding; zero new object-existence oracle.
        let profile_path = home.path().join("projects").join(ws).join("profile.json");
        let orig_profile = std::fs::read_to_string(&profile_path).unwrap();
        std::fs::write(
            &profile_path,
            orig_profile.replace(&policy.conversation_id, "other-conv-id"),
        )
        .unwrap();
        let out_of_scope = handle_decide_approval(&ctx, req.clone()).await.unwrap();
        assert_eq!(out_of_scope["code"], "NOT_FOUND", "{out_of_scope}");
        assert_eq!(readonly_vault_counts(home.path()), (0, 0, 0, 0));
        std::fs::write(&profile_path, &orig_profile).unwrap();

        // 3. Transient policy DB busy lock (pre-commit unentered):
        //    Explicit decision MUST return POLICY_UNAVAILABLE (not NOT_FOUND),
        //    and legacy decision MUST return POLICY_UNAVAILABLE without expiring the open approval.
        peer_store::shrink_policy_reader_memory();
        {
            let lock_conn =
                rusqlite::Connection::open(home.path().join("project-runtime/bot-access.sqlite"))
                    .unwrap();
            lock_conn
                .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")
                .unwrap();

            let busy_explicit = handle_decide_approval(&ctx, req.clone()).await.unwrap();
            assert_eq!(
                busy_explicit["code"], "POLICY_UNAVAILABLE",
                "transient busy must not be masked as NOT_FOUND: {busy_explicit}"
            );
            assert_eq!(readonly_vault_counts(home.path()), (0, 0, 0, 0));
            assert_eq!(
                approvals.find_project_approval(ws, "ap-busy").unwrap(),
                Some(opened.clone())
            );

            let busy_legacy = handle_decide_approval(
                &ctx,
                json!({
                    "workspaceId": ws,
                    "approvalId": "ap-busy",
                    "decision": "approve",
                    "duration": "once",
                }),
            )
            .await
            .unwrap();
            assert_eq!(
                busy_legacy["code"], "POLICY_UNAVAILABLE",
                "transient busy must not expire open approval as drifted: {busy_legacy}"
            );
            assert_eq!(
                approvals.find_project_approval(ws, "ap-busy").unwrap(),
                Some(opened.clone()),
                "open approval must stay untouched after transient read failure"
            );

            lock_conn.execute_batch("ROLLBACK;").unwrap();
        }

        // 4. Policy DB unavailable (corrupted migration marker) for verified active workspace -> POLICY_UNAVAILABLE.
        {
            let db =
                rusqlite::Connection::open(home.path().join("project-runtime/bot-access.sqlite"))
                    .unwrap();
            db.execute("UPDATE access_meta SET value='0' WHERE key='migrated'", [])
                .unwrap();
            let unavail = handle_decide_approval(&ctx, req.clone()).await.unwrap();
            assert_eq!(unavail["code"], "POLICY_UNAVAILABLE", "{unavail}");
            assert_eq!(readonly_vault_counts(home.path()), (0, 0, 0, 0));
            db.execute("UPDATE access_meta SET value='1' WHERE key='migrated'", [])
                .unwrap();
        }

        // 5. Confirmed version mismatch -> REVISION_CONFLICT (normal control).
        let mismatch = handle_decide_approval(
            &ctx,
            json!({
                "operationId": "op-rev-mismatch",
                "approvalId": "ap-busy",
                "workspaceId": ws,
                "decision": "allow_once",
                "expectedPolicyRevision": 999,
            }),
        )
        .await
        .unwrap();
        assert_eq!(mismatch["code"], "REVISION_CONFLICT", "{mismatch}");
        assert_eq!(mismatch["policyRevision"], policy.revision);

        // 6. Active workspace missing access_policy row -> read_existing returns PolicyUnavailable
        //    (per policy_initialization contract: read-only does not register); removing profile.json
        //    makes the workspace genuinely missing -> NOT_FOUND.
        {
            let db =
                rusqlite::Connection::open(home.path().join("project-runtime/bot-access.sqlite"))
                    .unwrap();
            db.execute("DELETE FROM access_policy WHERE workspaceId=?1", [ws])
                .unwrap();
            let missing_row = handle_decide_approval(&ctx, req.clone()).await.unwrap();
            assert_eq!(missing_row["code"], "POLICY_UNAVAILABLE", "{missing_row}");

            std::fs::remove_file(&profile_path).unwrap();
            let missing_profile = handle_decide_approval(&ctx, req.clone()).await.unwrap();
            assert_eq!(missing_profile["code"], "NOT_FOUND", "{missing_profile}");
            std::fs::write(&profile_path, &orig_profile).unwrap();
        }
        // Restore row for post-commit receipt check.
        store.read_or_register(ws, &at).unwrap();
        store
            .prepare_vault_choice("op-busy-1", &req, &opened, policy.revision)
            .unwrap();
        let decided = approvals
            .decide(
                &opened,
                ApprovalState::Approved,
                ApprovalDecision::LocalUser,
                &at,
                None,
                None,
            )
            .unwrap();
        let saved_receipt = store
            .remember_approval_result("op-busy-1", &req, &json!({"ok": true, "approval": decided}))
            .unwrap();
        assert_eq!(saved_receipt, json!({"ok": true, "approval": decided}));
        let counts_after_commit = readonly_vault_counts(home.path());
        assert_eq!(counts_after_commit, (0, 1, 0, 0));

        // Keep one read-only observer so data_version also catches same-value rewrites.
        let vault = rusqlite::Connection::open_with_flags(
            home.path().join("project-runtime/vault.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let snapshot = || {
            let version: i64 = vault
                .query_row("PRAGMA data_version", [], |row| row.get(0))
                .unwrap();
            let row: (String, String) = vault
                .query_row(
                    "SELECT fingerprint, receipt FROM vault_rule_operations WHERE operation_id=?1",
                    ["op-busy-1"],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            (version, row)
        };
        let committed = snapshot();
        let assert_completed = || {
            assert!(matches!(
                store.approval_replay("op-busy-1", &req).unwrap(),
                ApprovalReplay::Completed(v) if v == saved_receipt
            ));
            assert_eq!(
                store.vault_approval_receipt("op-busy-1", &req).unwrap(),
                Some(saved_receipt.clone())
            );
        };
        assert_completed();

        // 7. A reserved receipt slot cannot establish authority with a bad migration marker.
        {
            let db =
                rusqlite::Connection::open(home.path().join("project-runtime/bot-access.sqlite"))
                    .unwrap();
            let set_marker = |from: &str, to: &str| {
                assert_eq!(
                    db.execute(
                        "UPDATE access_meta SET value=?2 WHERE key='migrated' AND value=?1",
                        [from, to],
                    )
                    .unwrap(),
                    1
                );
            };
            set_marker("1", "0");
            assert!(matches!(
                store.approval_replay("op-busy-1", &req),
                Err(RuleError::Store(StoreError::PolicyUnavailable))
            ));
            assert_eq!(
                store.vault_approval_receipt("op-busy-1", &req),
                Err(RuleError::Store(StoreError::PolicyUnavailable))
            );
            let rpc_during_unavail = handle_decide_approval(&ctx, req.clone()).await.unwrap();
            assert_eq!(rpc_during_unavail["code"], "POLICY_UNAVAILABLE");
            assert_eq!(
                rpc_during_unavail,
                json!({"ok": false, "code": "POLICY_UNAVAILABLE"})
            );
            assert_eq!(snapshot(), committed);
            assert_eq!(readonly_vault_counts(home.path()), counts_after_commit);
            set_marker("0", "1");
        }
        // Restoring the original authority allows replay without a new decision or write.
        assert_completed();
        assert_eq!(
            handle_decide_approval(&ctx, req).await.unwrap(),
            saved_receipt
        );
        assert_eq!(snapshot(), committed);
        assert_eq!(readonly_vault_counts(home.path()), counts_after_commit);
        drop(vault);
        #[cfg(not(feature = "local-acceptance"))]
        engine.shutdown_and_drain().await;
        #[cfg(feature = "local-acceptance")]
        home.finish().await;
    }
}
